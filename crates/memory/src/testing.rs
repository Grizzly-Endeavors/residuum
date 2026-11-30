//! A fixed-reply model provider for tests that run the observer or reflector
//! (feature `test-support`).

use async_trait::async_trait;

use residuum_inference::{
    CompletionOptions, InferenceError, InferenceProvider, InferenceResponse, Message,
    ToolDefinition, Usage,
};

/// A mock [`InferenceProvider`] that returns a fixed response for every `complete` call.
pub struct MockMemoryProvider {
    response: String,
    usage: Option<Usage>,
}

impl MockMemoryProvider {
    /// A provider whose every completion is `response`, reporting no usage.
    #[must_use]
    pub fn new(response: &str) -> Self {
        Self {
            response: response.to_string(),
            usage: None,
        }
    }

    /// This provider, reporting `usage` on every completion.
    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = Some(usage);
        self
    }
}

#[async_trait]
impl InferenceProvider for MockMemoryProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _options: &CompletionOptions,
    ) -> Result<InferenceResponse, InferenceError> {
        let mut response = InferenceResponse::new(self.response.clone(), vec![]);
        response.usage = self.usage;
        Ok(response)
    }

    fn model_name(&self) -> &'static str {
        "mock-memory"
    }
}

/// What a [`ScriptedMemoryProvider`] was asked: each call's prompt text, in order.
pub type RecordedPrompts = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// A mock [`InferenceProvider`] that answers calls from a script, in order,
/// then with a fixed reply once the script runs out, and records the prompt
/// of every call.
pub struct ScriptedMemoryProvider {
    script: std::sync::Mutex<std::collections::VecDeque<Result<String, String>>>,
    fallback: String,
    prompts: RecordedPrompts,
}

impl ScriptedMemoryProvider {
    /// A provider that answers with `fallback` once its script is spent.
    #[must_use]
    pub fn new(fallback: &str) -> Self {
        Self {
            script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            fallback: fallback.to_string(),
            prompts: RecordedPrompts::default(),
        }
    }

    /// Queue replies for the first calls: `Ok` is the response text, `Err`
    /// an API failure carrying that message.
    #[must_use]
    pub fn with_script(self, replies: Vec<Result<String, String>>) -> Self {
        *self
            .script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = replies.into();
        self
    }

    /// The prompts of every call so far, shared with this provider.
    #[must_use]
    pub fn prompts(&self) -> RecordedPrompts {
        std::sync::Arc::clone(&self.prompts)
    }
}

#[async_trait]
impl InferenceProvider for ScriptedMemoryProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _options: &CompletionOptions,
    ) -> Result<InferenceResponse, InferenceError> {
        let prompt = messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(prompt);
        let next = self
            .script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        match next.unwrap_or_else(|| Ok(self.fallback.clone())) {
            Ok(text) => Ok(InferenceResponse::new(text, vec![])),
            Err(message) => Err(InferenceError::Api(message)),
        }
    }

    fn model_name(&self) -> &'static str {
        "scripted-memory"
    }
}
