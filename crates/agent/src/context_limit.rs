//! Keeping a request inside the model's context window: where to cut the
//! oldest messages out of a request estimated to be too large.

use residuum_inference::{Message, Role};
use residuum_memory::tokens::estimate_message_tokens;

/// A request estimated past this share of the context window is trimmed. The
/// estimate counts about four characters per token, so it can run low for
/// code or non-English text; the margin absorbs that.
const LIMIT_PERCENT: usize = 90;

/// The estimated size above which a request is trimmed.
pub(crate) fn trim_threshold(context_limit_tokens: usize) -> usize {
    context_limit_tokens.saturating_mul(LIMIT_PERCENT) / 100
}

/// Where a trimmed request starts in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrimPlan {
    /// Index of the first message kept; everything before it is left out.
    pub(crate) start: usize,
    /// Whether leaving those out is estimated to bring the request under the
    /// threshold. False when the turn's own messages are what's too large.
    pub(crate) enough: bool,
}

/// Pick where the request should start so it drops about `over_by` tokens.
///
/// A request starts at a user message, so no tool result is left without the
/// call that produced it. The turn's own messages (`turn_start` on) are always
/// kept. Returns `None` when there is nothing older to leave out.
pub(crate) fn plan_trim(
    messages: &[Message],
    turn_start: usize,
    over_by: usize,
) -> Option<TrimPlan> {
    let mut dropped_tokens = 0;
    let mut best = None;
    for (index, message) in messages.iter().enumerate().take(turn_start + 1) {
        if index > 0 && message.role == Role::User {
            best = Some(TrimPlan {
                start: index,
                enough: dropped_tokens >= over_by,
            });
            if dropped_tokens >= over_by {
                break;
            }
        }
        dropped_tokens += estimate_message_tokens(std::slice::from_ref(message));
    }
    best
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "test code uses indexing for clarity"
)]
mod tests {
    use super::*;

    fn chatter(turns: usize, chars: usize) -> Vec<Message> {
        (0..turns)
            .flat_map(|_| {
                [
                    Message::user("u".repeat(chars)),
                    Message::assistant("a".repeat(chars), None),
                ]
            })
            .collect()
    }

    #[test]
    fn threshold_is_ninety_percent_of_the_limit() {
        assert_eq!(trim_threshold(1_000_000), 900_000);
        assert_eq!(trim_threshold(0), 0);
    }

    #[test]
    fn cuts_at_the_first_user_message_that_drops_enough() {
        let messages = chatter(10, 4_000);
        let per_message = estimate_message_tokens(&messages[..1]);
        let plan = plan_trim(&messages, 18, per_message * 5).unwrap();
        assert!(
            plan.enough,
            "dropping the cut-off prefix should cover the overage"
        );
        assert_eq!(
            messages[plan.start].role,
            Role::User,
            "a request starts at a user message"
        );
        assert_eq!(
            plan.start, 6,
            "the first user message after 5+ messages' worth"
        );
    }

    #[test]
    fn never_cuts_into_the_turn() {
        let messages = chatter(10, 4_000);
        let plan = plan_trim(&messages, 10, usize::MAX).unwrap();
        assert!(!plan.enough, "no cut can cover an impossible overage");
        assert_eq!(
            plan.start, 10,
            "everything older than the turn is dropped, nothing else"
        );
    }

    #[test]
    fn never_splits_a_tool_call_from_its_result() {
        let mut messages = vec![Message::user("first")];
        messages.push(Message::assistant(
            String::new(),
            Some(vec![residuum_inference::ToolCall {
                id: "c1".to_string(),
                name: "echo".to_string(),
                arguments: serde_json::json!({}),
                server: None,
            }]),
        ));
        messages.push(Message::tool("x".repeat(40_000), "c1"));
        messages.push(Message::assistant("done".to_string(), None));
        messages.push(Message::user("second"));
        let plan = plan_trim(&messages, 4, 1).unwrap();
        assert_eq!(plan.start, 4, "the cut falls between whole turns");
    }

    #[test]
    fn nothing_to_drop_when_the_turn_starts_the_history() {
        let messages = vec![Message::user("only")];
        assert_eq!(plan_trim(&messages, 0, 100), None);
        assert_eq!(plan_trim(&[], 0, 100), None);
    }
}
