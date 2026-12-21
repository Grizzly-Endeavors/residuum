//! Teams conversation references and the persisted Teams state.
//!
//! Proactive messages (scheduled results, `send_message`) need a stored
//! conversation reference because Teams gives the bot no way to open a chat
//! with nothing to go on.

use serde::{Deserialize, Serialize};

use crate::chat_state::{ChatStateStore, ConversationRecord};
use residuum_bus::origin::ConversationKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ConversationRef {
    pub(super) conversation_id: String,
    pub(super) service_url: String,
    pub(super) kind: ConversationKind,
    pub(super) label: String,
}

/// The conversation id without the `;messageid=…` thread suffix; the store
/// holds one entry per channel or chat, never per thread.
pub(super) fn base_conversation_id(conversation_id: &str) -> &str {
    conversation_id
        .split_once(';')
        .map_or(conversation_id, |(base, _)| base)
}

impl ConversationRef {
    /// This stored reference addressed at `conversation_id`, so a reply to a
    /// thread-scoped id lands in that thread instead of starting a new post.
    pub(super) fn scoped_to(mut self, conversation_id: &str) -> Self {
        if base_conversation_id(conversation_id) == self.conversation_id {
            conversation_id.clone_into(&mut self.conversation_id);
        }
        self
    }
}

impl ConversationRecord for ConversationRef {
    fn kind(&self) -> ConversationKind {
        self.kind
    }

    fn label(&self) -> &str {
        &self.label
    }
}

pub(super) type TeamsStore = ChatStateStore<ConversationRef>;

#[cfg(test)]
mod tests {
    use super::*;

    fn stored() -> ConversationRef {
        ConversationRef {
            conversation_id: "19:abc@thread.tacv2".to_string(),
            service_url: "https://smba.trafficmanager.net/amer/".to_string(),
            kind: ConversationKind::Channel,
            label: "#builds".to_string(),
        }
    }

    #[test]
    fn thread_scoped_id_resolves_through_the_base_reference() {
        let thread_id = "19:abc@thread.tacv2;messageid=1700";
        let target = stored().scoped_to(thread_id);

        assert_eq!(target.conversation_id, thread_id);
        assert_eq!(target.label, "#builds");
    }

    #[test]
    fn base_id_leaves_the_stored_reference_unchanged() {
        assert_eq!(stored().scoped_to("19:abc@thread.tacv2"), stored());
    }

    #[test]
    fn unrelated_id_does_not_retarget_the_reference() {
        assert_eq!(
            stored().scoped_to("19:other@thread.tacv2;messageid=1"),
            stored()
        );
    }
}
