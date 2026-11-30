//! In-memory recent message history before observation.

use chrono::{DateTime, Utc};
use residuum_inference::{ImageData, Message};

use crate::prefix_watch::PrefixWatch;
use crate::turn::ModelRequest;

/// In-memory buffer holding recent conversation messages before observation,
/// with the time each message entered the buffer.
///
/// It is the conversation's state, so it also watches the model requests
/// built from it: each request is compared with the previous one, and a
/// change to a part already sent (which ends the provider's cached prefix
/// there) is logged. Clearing or prepending counts as a rewrite, which makes
/// the next request's history change expected.
pub struct RecentMessages {
    messages: Vec<Message>,
    /// When each entry of `messages` (same index) entered the buffer.
    recorded_at: Vec<DateTime<Utc>>,
    prefix_watch: PrefixWatch,
}

/// The text that stands in for an image once it has been seen: its media type
/// and approximate size, as the model and the reader of the history would
/// otherwise have no trace of it.
fn image_note(image: &ImageData) -> String {
    let bytes = image.data.len() / 4 * 3;
    let size = if bytes >= 1_000_000 {
        format!("{}.{} MB", bytes / 1_000_000, bytes % 1_000_000 / 100_000)
    } else {
        format!("{} KB", bytes.div_ceil(1_000).max(1))
    };
    format!("[Image: {}, {size}]", image.request_media_type())
}

impl Default for RecentMessages {
    fn default() -> Self {
        Self::new()
    }
}

impl RecentMessages {
    /// Create a new empty message buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
            recorded_at: Vec::new(),
            prefix_watch: PrefixWatch::default(),
        }
    }

    /// Add a message to the recent history.
    pub fn push(&mut self, message: Message) {
        self.messages.push(message);
        self.recorded_at.push(Utc::now());
    }

    /// Get all recent messages.
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Get messages starting from the given index.
    #[must_use]
    pub fn messages_since(&self, idx: usize) -> &[Message] {
        self.messages.get(idx..).unwrap_or_default()
    }

    /// When each message from the given index on entered the buffer, in the
    /// same order as [`Self::messages_since`].
    #[must_use]
    pub fn recorded_at_since(&self, idx: usize) -> &[DateTime<Utc>] {
        self.recorded_at.get(idx..).unwrap_or_default()
    }

    /// A copy of the history from `start` on, for building a request that
    /// leaves the older messages out. The copy watches nothing; the history
    /// it was cut from stays whole.
    #[must_use]
    pub(crate) fn suffix_from(&self, start: usize) -> Self {
        Self {
            messages: self.messages.get(start..).unwrap_or_default().to_vec(),
            recorded_at: self.recorded_at.get(start..).unwrap_or_default().to_vec(),
            prefix_watch: PrefixWatch::default(),
        }
    }

    /// Replace every image in the history with a one-line text note naming
    /// its type and size, so the base64 is no longer sent with each request or
    /// kept in the buffer. Returns how many images were replaced.
    ///
    /// Only meant for images the model has already been sent. The change
    /// rewrites history on purpose, so the next request's difference is
    /// expected rather than logged as a cache break.
    pub(crate) fn shed_images(&mut self) -> usize {
        let mut shed = 0;
        for message in &mut self.messages {
            if message.images.is_empty() {
                continue;
            }
            let notes: Vec<String> = message.images.drain(..).map(|i| image_note(&i)).collect();
            shed += notes.len();
            for note in notes {
                if !message.content.is_empty() {
                    message.content.push('\n');
                }
                message.content.push_str(&note);
            }
        }
        if shed > 0 {
            self.prefix_watch.history_rewritten();
        }
        shed
    }

    /// Get the current message count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Append all messages to the end of the buffer.
    pub fn extend(&mut self, messages: Vec<Message>) {
        let now = Utc::now();
        self.recorded_at
            .extend(std::iter::repeat_n(now, messages.len()));
        self.messages.extend(messages);
    }

    /// Remove all messages from the buffer.
    pub fn clear(&mut self) {
        self.messages.clear();
        self.recorded_at.clear();
        self.prefix_watch.history_rewritten();
    }

    /// Compare `request`, built from this history, with the previous request
    /// and log each earlier part that changed. `within_turn` is whether it is
    /// a later call of the same turn.
    pub(crate) fn watch_request(&mut self, request: &ModelRequest, within_turn: bool) {
        self.prefix_watch.observe(request, within_turn);
    }

    /// Check if the buffer is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Return the last `n` user/assistant text-only exchange pairs.
    ///
    /// Walks backward through messages to find pairs of user + assistant
    /// messages that have text content and no tool calls. Returns them
    /// flattened in chronological order.
    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "bounds guaranteed by loop invariants: i is decremented after the i > 0 check, so i < len; j < i < len at every inner access"
    )]
    pub fn last_exchanges(&self, n: usize) -> Vec<Message> {
        if n == 0 {
            return Vec::new();
        }

        let mut pairs: Vec<(Message, Message)> = Vec::new();
        let mut i = self.messages.len();

        while i > 0 && pairs.len() < n {
            i -= 1;
            let msg = &self.messages[i];

            // Look for an assistant message with text and no tool calls
            if msg.role != residuum_inference::Role::Assistant {
                continue;
            }
            if msg.content.is_empty() || msg.tool_calls.is_some() {
                continue;
            }

            // Walk backward to find the preceding user message, skipping
            // tool results and assistant messages with tool calls (the tool
            // call/result chain between a user message and the final text reply).
            let mut j = i;
            while j > 0 {
                j -= 1;
                let prev = &self.messages[j];
                if prev.role == residuum_inference::Role::User && !prev.content.is_empty() {
                    pairs.push((prev.clone(), msg.clone()));
                    i = j; // continue scanning before this user message
                    break;
                }
                // Skip tool results and assistant-with-tool-calls (mid-chain)
                if prev.role == residuum_inference::Role::Tool {
                    continue;
                }
                if prev.role == residuum_inference::Role::Assistant && prev.tool_calls.is_some() {
                    continue;
                }
                // Any other message type means no matching user message
                break;
            }
        }

        pairs.reverse();
        pairs.into_iter().flat_map(|(u, a)| [u, a]).collect()
    }

    /// Insert messages at the beginning of the buffer.
    pub fn prepend(&mut self, messages: Vec<Message>) {
        if messages.is_empty() {
            return;
        }
        let mut new_recorded_at = vec![Utc::now(); messages.len()];
        new_recorded_at.append(&mut self.recorded_at);
        self.recorded_at = new_recorded_at;
        let mut new_messages = messages;
        new_messages.append(&mut self.messages);
        self.messages = new_messages;
        self.prefix_watch.history_rewritten();
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "test code uses indexing for clarity"
)]
mod tests {
    use super::*;

    fn push_user_msg(recent: &mut RecentMessages, content: &str) {
        recent.push(Message::user(content));
    }

    #[test]
    fn starts_empty() {
        let recent = RecentMessages::new();
        assert!(recent.messages().is_empty(), "new buffer should be empty");
        assert!(recent.is_empty(), "new buffer should report empty");
        assert_eq!(recent.len(), 0, "new buffer should have length 0");
    }

    #[test]
    fn push_and_get() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "hello");

        assert_eq!(recent.messages().len(), 1, "should have one message");
        assert_eq!(recent.len(), 1, "len should match");
        assert_eq!(
            recent.messages().first().map(|m| &m.content),
            Some(&"hello".to_string()),
            "content should match"
        );
    }

    #[test]
    fn messages_since_returns_tail() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "first");
        push_user_msg(&mut recent, "second");
        push_user_msg(&mut recent, "third");

        let tail = recent.messages_since(1);
        assert_eq!(tail.len(), 2, "should return last two messages");
        assert_eq!(
            tail.first().map(|m| m.content.as_str()),
            Some("second"),
            "first in tail should be 'second'"
        );
    }

    fn push_assistant_msg(recent: &mut RecentMessages, content: &str) {
        recent.push(Message::assistant(content, None));
    }

    fn push_tool_msg(recent: &mut RecentMessages, content: &str) {
        recent.push(Message::tool(content, "call_1"));
    }

    fn push_assistant_with_tools(recent: &mut RecentMessages) {
        recent.push(Message::assistant(
            String::new(),
            Some(vec![residuum_inference::ToolCall {
                id: "call_1".to_string(),
                name: "exec".to_string(),
                arguments: serde_json::json!({"command": "echo test"}),
                server: None,
            }]),
        ));
    }

    #[test]
    fn last_exchanges_empty_buffer() {
        let recent = RecentMessages::new();
        let exchanges = recent.last_exchanges(3);
        assert!(exchanges.is_empty(), "empty buffer should return empty");
    }

    #[test]
    fn last_exchanges_no_text_responses() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "hello");
        push_assistant_with_tools(&mut recent);
        push_tool_msg(&mut recent, "tool result");

        let exchanges = recent.last_exchanges(3);
        assert!(
            exchanges.is_empty(),
            "no text-only assistant responses should return empty"
        );
    }

    #[test]
    fn last_exchanges_single_exchange() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "hello");
        push_assistant_msg(&mut recent, "hi there");

        let exchanges = recent.last_exchanges(3);
        assert_eq!(
            exchanges.len(),
            2,
            "should return one exchange (2 messages)"
        );
        assert_eq!(exchanges[0].content, "hello");
        assert_eq!(exchanges[1].content, "hi there");
    }

    #[test]
    fn last_exchanges_three_from_longer_history() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "first");
        push_assistant_msg(&mut recent, "first reply");
        push_user_msg(&mut recent, "second");
        push_assistant_msg(&mut recent, "second reply");
        push_user_msg(&mut recent, "third");
        push_assistant_msg(&mut recent, "third reply");
        push_user_msg(&mut recent, "fourth");
        push_assistant_msg(&mut recent, "fourth reply");

        let exchanges = recent.last_exchanges(3);
        assert_eq!(exchanges.len(), 6, "should return 3 exchanges (6 messages)");
        assert_eq!(exchanges[0].content, "second");
        assert_eq!(exchanges[1].content, "second reply");
        assert_eq!(exchanges[4].content, "fourth");
        assert_eq!(exchanges[5].content, "fourth reply");
    }

    #[test]
    fn last_exchanges_skips_tool_messages() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "run a command");
        push_assistant_with_tools(&mut recent);
        push_tool_msg(&mut recent, "tool result");
        push_assistant_msg(&mut recent, "the result was: test");
        push_user_msg(&mut recent, "thanks");
        push_assistant_msg(&mut recent, "you're welcome");

        let exchanges = recent.last_exchanges(3);
        // Should find "thanks"/"you're welcome" and "run a command"/"the result was: test"
        assert_eq!(
            exchanges.len(),
            4,
            "should find 2 text exchanges (4 messages), skipping tool call"
        );
        assert_eq!(exchanges[0].content, "run a command");
        assert_eq!(exchanges[1].content, "the result was: test");
        assert_eq!(exchanges[2].content, "thanks");
        assert_eq!(exchanges[3].content, "you're welcome");
    }

    #[test]
    fn prepend_to_empty() {
        let mut recent = RecentMessages::new();
        recent.prepend(vec![
            Message::user("prepended"),
            Message::assistant("response", None),
        ]);
        assert_eq!(recent.len(), 2, "should have 2 messages");
        assert_eq!(
            recent.messages()[0].content,
            "prepended",
            "first should be prepended"
        );
    }

    #[test]
    fn prepend_then_push() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "original");
        recent.prepend(vec![Message::user("prepended")]);
        assert_eq!(recent.len(), 2, "should have 2 messages");
        assert_eq!(
            recent.messages()[0].content,
            "prepended",
            "prepended should be first"
        );
        assert_eq!(
            recent.messages()[1].content,
            "original",
            "original should be second"
        );
    }

    #[test]
    fn messages_since_beyond_length() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "only");

        let tail = recent.messages_since(100);
        assert!(tail.is_empty(), "beyond-length index should return empty");
    }

    #[test]
    fn messages_since_zero_returns_all() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "first");
        push_user_msg(&mut recent, "second");

        let all = recent.messages_since(0);
        assert_eq!(all.len(), 2, "index 0 should return all messages");
    }

    #[test]
    fn last_exchanges_zero_n_returns_empty() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "hello");
        push_assistant_msg(&mut recent, "hi");

        let exchanges = recent.last_exchanges(0);
        assert!(
            exchanges.is_empty(),
            "n=0 should return empty regardless of buffer contents"
        );
    }

    #[test]
    fn extend_appends_messages() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "first");
        recent.extend(vec![
            Message::user("second"),
            Message::assistant("third", None),
        ]);
        assert_eq!(recent.len(), 3, "extend should append all messages");
        assert_eq!(
            recent.messages()[2].content,
            "third",
            "last message should be from extend"
        );
    }

    #[test]
    fn records_when_each_message_entered() {
        let mut recent = RecentMessages::new();
        let before = Utc::now();
        push_user_msg(&mut recent, "first");
        recent.extend(vec![Message::user("second")]);
        recent.prepend(vec![Message::user("zeroth")]);
        let after = Utc::now();

        let recorded = recent.recorded_at_since(0);
        assert_eq!(recorded.len(), 3, "every message should have a time");
        assert!(
            recorded.iter().all(|at| *at >= before && *at <= after),
            "each time should be when the message entered the buffer"
        );
        assert_eq!(
            recent.recorded_at_since(1),
            &recorded[1..],
            "times should line up with messages_since"
        );

        recent.clear();
        assert!(
            recent.recorded_at_since(0).is_empty(),
            "clear should drop the times too"
        );
    }

    #[test]
    fn prepend_empty_vec_is_noop() {
        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "existing");
        recent.prepend(vec![]);
        assert_eq!(
            recent.len(),
            1,
            "prepending empty vec should not change length"
        );
        assert_eq!(
            recent.messages()[0].content,
            "existing",
            "existing message should be unchanged"
        );
    }

    /// The request a turn would build from `recent`, with a fixed system
    /// prompt and no tools.
    fn request_from(recent: &RecentMessages) -> ModelRequest {
        let mut messages = vec![Message::system("prompt")];
        messages.extend(recent.messages().iter().cloned());
        ModelRequest {
            messages,
            tools: Vec::new(),
            options: residuum_inference::CompletionOptions::default(),
            layout: crate::context::RequestLayout::default(),
        }
    }

    fn watched_causes(recent: &mut RecentMessages) -> Vec<crate::prefix_watch::Cause> {
        let request = request_from(recent);
        recent
            .prefix_watch
            .compare(&request, false)
            .into_iter()
            .map(|divergence| divergence.cause)
            .collect()
    }

    #[test]
    fn rotating_the_history_makes_the_next_request_s_change_expected() {
        use crate::prefix_watch::Cause;

        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "q1");
        push_assistant_msg(&mut recent, "a1");
        push_user_msg(&mut recent, "q2");
        push_assistant_msg(&mut recent, "a2");
        assert!(watched_causes(&mut recent).is_empty(), "the first request");

        let retained = recent.last_exchanges(1);
        recent.clear();
        recent.prepend(retained);
        assert_eq!(
            watched_causes(&mut recent),
            vec![Cause::HistoryRewritten],
            "rotation rewrites the history on purpose"
        );

        push_user_msg(&mut recent, "q3");
        assert!(
            watched_causes(&mut recent).is_empty(),
            "appending after the rotation keeps the prefix"
        );
    }

    fn png(base64_chars: usize) -> ImageData {
        ImageData {
            media_type: "image/png".to_string(),
            data: "A".repeat(base64_chars),
        }
    }

    #[test]
    fn shedding_swaps_each_image_for_a_note_with_its_type_and_size() {
        let mut recent = RecentMessages::new();
        recent.push(Message::user_with_images(
            "look at this",
            vec![png(400_000), png(4_000_000)],
        ));
        recent.push(Message::tool_with_images("read", "call-1", vec![png(8)]));
        recent.push(Message::user("no picture here"));

        assert_eq!(recent.shed_images(), 3);

        let messages = recent.messages();
        assert!(messages.iter().all(|m| m.images.is_empty()));
        assert_eq!(
            messages[0].content,
            "look at this\n[Image: image/png, 300 KB]\n[Image: image/png, 3.0 MB]"
        );
        assert_eq!(messages[1].content, "read\n[Image: image/png, 1 KB]");
        assert_eq!(messages[2].content, "no picture here");
        assert_eq!(recent.shed_images(), 0, "nothing is left to shed");
    }

    #[test]
    fn an_image_with_no_caption_becomes_just_the_note() {
        let mut recent = RecentMessages::new();
        recent.push(Message::user_with_images("", vec![png(40)]));
        recent.shed_images();
        assert_eq!(recent.messages()[0].content, "[Image: image/png, 1 KB]");
    }

    #[test]
    fn shedding_images_makes_the_next_request_s_change_expected() {
        use crate::prefix_watch::Cause;

        let mut recent = RecentMessages::new();
        recent.push(Message::user_with_images("look", vec![png(40)]));
        assert!(watched_causes(&mut recent).is_empty(), "the first request");

        recent.shed_images();
        assert_eq!(watched_causes(&mut recent), vec![Cause::HistoryRewritten]);
    }

    #[test]
    fn a_history_changed_in_place_is_not_a_rewrite() {
        use crate::prefix_watch::Cause;

        let mut recent = RecentMessages::new();
        push_user_msg(&mut recent, "q1");
        push_assistant_msg(&mut recent, "a1");
        assert!(watched_causes(&mut recent).is_empty(), "the first request");

        let mut edited = RecentMessages::new();
        edited.prefix_watch = std::mem::take(&mut recent.prefix_watch);
        push_user_msg(&mut edited, "q1, edited");
        push_assistant_msg(&mut edited, "a1");
        assert_eq!(
            watched_causes(&mut edited),
            vec![Cause::HistoryChanged],
            "a changed message nothing rewrote is a cache break"
        );
    }
}
