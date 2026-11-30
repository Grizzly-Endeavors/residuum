//! Tracks consecutive failures of an automatic, repeatedly-triggered
//! operation (e.g. the observer's extract call, the reflector's compress
//! pass) so a caller can back off between retries instead of re-attempting
//! — and re-spending, for an LLM call — on every trigger, and so the user
//! is told once when a failure streak starts and once when it clears,
//! rather than either never or on every single retry.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Starting backoff after the first failure in a streak.
const BASE_BACKOFF: Duration = Duration::from_secs(60);
/// Backoff never grows past this, so a long-broken subsystem still retries
/// (and can notice its own recovery) at a bounded interval.
const MAX_BACKOFF: Duration = Duration::from_hours(1);

/// Whether an automatic attempt should proceed right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryGate {
    /// No active backoff (or it has elapsed) — go ahead and attempt.
    Proceed,
    /// Still backing off from a prior failure; skip this attempt. The user
    /// was already notified when the streak started, so this is silent.
    Skip,
}

/// What the caller should tell the user, if anything, after recording an
/// outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeAction {
    /// A repeat failure or success within an already-known state — say
    /// nothing new.
    None,
    /// The first failure of a new streak: notify once, in plain language.
    FailureStarted,
    /// The first success after a failing streak: notify that it recovered.
    Recovered,
}

struct State {
    consecutive_failures: u32,
    backoff_until: Option<Instant>,
    /// Whether this streak has already raised its alarm.
    alarmed: bool,
}

/// Thread-safe failure/backoff tracker. Cheap enough to check on every
/// automatic trigger attempt; never held across an `await`.
pub struct BackoffTracker {
    state: Mutex<State>,
}

impl Default for BackoffTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl BackoffTracker {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                consecutive_failures: 0,
                backoff_until: None,
                alarmed: false,
            }),
        }
    }

    /// Failures in a row so far in the current streak; 0 when the last
    /// attempt succeeded.
    #[must_use]
    pub fn consecutive_failures(&self) -> u32 {
        self.lock().consecutive_failures
    }

    /// Claim the one alarm a failure streak gets: `true` when `due` and this
    /// streak has not alarmed yet. A success clears the claim, so the next
    /// streak can alarm again.
    pub fn claim_alarm(&self, due: bool) -> bool {
        let mut state = self.lock();
        if due && state.consecutive_failures > 0 && !state.alarmed {
            state.alarmed = true;
            true
        } else {
            false
        }
    }

    /// Whether an automatic attempt should proceed right now, or be skipped
    /// because a prior failure's backoff hasn't elapsed yet.
    #[must_use]
    pub fn gate(&self) -> RetryGate {
        let state = self.lock();
        match state.backoff_until {
            Some(until) if Instant::now() < until => RetryGate::Skip,
            _ => RetryGate::Proceed,
        }
    }

    /// Record a failed attempt, advancing the backoff. Returns
    /// [`NoticeAction::FailureStarted`] exactly when this is the first
    /// failure of a new streak.
    pub fn record_failure(&self) -> NoticeAction {
        let mut state = self.lock();
        let is_new_streak = state.consecutive_failures == 0;
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        state.backoff_until = Some(Instant::now() + backoff_for(state.consecutive_failures));
        if is_new_streak {
            NoticeAction::FailureStarted
        } else {
            NoticeAction::None
        }
    }

    /// Record a successful attempt, clearing any backoff. Returns
    /// [`NoticeAction::Recovered`] exactly when this follows a failing
    /// streak.
    pub fn record_success(&self) -> NoticeAction {
        let mut state = self.lock();
        let was_failing = state.consecutive_failures > 0;
        state.consecutive_failures = 0;
        state.backoff_until = None;
        state.alarmed = false;
        if was_failing {
            NoticeAction::Recovered
        } else {
            NoticeAction::None
        }
    }

    /// Clear any active backoff wait while keeping `consecutive_failures`
    /// intact, so a configuration reload lets the next attempt run immediately
    /// against the updated config and still emits [`NoticeAction::Recovered`]
    /// when it succeeds.
    pub fn clear_backoff_wait(&self) {
        self.lock().backoff_until = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Exponential backoff, doubling per consecutive failure and capped at
/// [`MAX_BACKOFF`]: 1m, 2m, 4m, 8m, ... up to 1h.
fn backoff_for(consecutive_failures: u32) -> Duration {
    // Cap the exponent itself (not just the result) so the shift below
    // never overflows u64 on a very long failure streak.
    let exponent = consecutive_failures.saturating_sub(1).min(10);
    let secs = BASE_BACKOFF.as_secs().saturating_mul(1_u64 << exponent);
    Duration::from_secs(secs).min(MAX_BACKOFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_open_with_no_backoff() {
        let tracker = BackoffTracker::new();
        assert_eq!(tracker.gate(), RetryGate::Proceed);
    }

    #[test]
    fn first_failure_notifies_and_starts_backoff() {
        let tracker = BackoffTracker::new();
        assert_eq!(tracker.record_failure(), NoticeAction::FailureStarted);
        assert_eq!(
            tracker.gate(),
            RetryGate::Skip,
            "an attempt right after a failure must be backed off"
        );
    }

    #[test]
    fn repeat_failures_in_the_same_streak_do_not_renotify() {
        let tracker = BackoffTracker::new();
        assert_eq!(tracker.record_failure(), NoticeAction::FailureStarted);
        assert_eq!(tracker.record_failure(), NoticeAction::None);
        assert_eq!(tracker.record_failure(), NoticeAction::None);
    }

    #[test]
    fn success_after_failures_notifies_recovery_and_clears_backoff() {
        let tracker = BackoffTracker::new();
        tracker.record_failure();
        assert_eq!(tracker.record_success(), NoticeAction::Recovered);
        assert_eq!(
            tracker.gate(),
            RetryGate::Proceed,
            "backoff must clear on recovery"
        );
    }

    #[test]
    fn success_with_no_prior_failures_does_not_notify() {
        let tracker = BackoffTracker::new();
        assert_eq!(tracker.record_success(), NoticeAction::None);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_for(1), Duration::from_secs(60));
        assert_eq!(backoff_for(2), Duration::from_secs(120));
        assert_eq!(backoff_for(3), Duration::from_secs(240));
        assert_eq!(
            backoff_for(20),
            MAX_BACKOFF,
            "must cap rather than overflow"
        );
    }

    #[test]
    fn a_later_failure_extends_backoff_past_the_first() {
        let tracker = BackoffTracker::new();
        tracker.record_failure();
        let first_deadline = tracker.lock().backoff_until;
        tracker.record_failure();
        let second_deadline = tracker.lock().backoff_until;
        assert!(
            second_deadline > first_deadline,
            "second consecutive failure should push the deadline further out"
        );
    }

    #[test]
    fn counts_consecutive_failures_until_a_success() {
        let tracker = BackoffTracker::new();
        assert_eq!(tracker.consecutive_failures(), 0);
        tracker.record_failure();
        tracker.record_failure();
        assert_eq!(tracker.consecutive_failures(), 2);
        tracker.record_success();
        assert_eq!(tracker.consecutive_failures(), 0);
    }

    #[test]
    fn a_streak_gets_one_alarm_and_a_success_rearms_it() {
        let tracker = BackoffTracker::new();
        assert!(
            !tracker.claim_alarm(true),
            "no failures, so nothing to alarm about"
        );

        tracker.record_failure();
        assert!(!tracker.claim_alarm(false), "not due yet");
        assert!(tracker.claim_alarm(true));
        assert!(!tracker.claim_alarm(true), "one alarm per streak");

        tracker.record_failure();
        assert!(!tracker.claim_alarm(true), "still the same streak");

        tracker.record_success();
        tracker.record_failure();
        assert!(tracker.claim_alarm(true), "a new streak can alarm again");
    }

    #[test]
    fn clear_backoff_wait_allows_immediate_retry_and_preserves_recovery_notice() {
        let tracker = BackoffTracker::new();
        assert_eq!(tracker.record_failure(), NoticeAction::FailureStarted);
        assert_eq!(tracker.gate(), RetryGate::Skip);

        tracker.clear_backoff_wait();
        assert_eq!(
            tracker.gate(),
            RetryGate::Proceed,
            "clearing backoff wait should allow the next attempt right away"
        );
        assert_eq!(
            tracker.record_success(),
            NoticeAction::Recovered,
            "preserving the failure streak should still emit Recovered on success"
        );
    }
}
