use crate::{
    Result,
    redaction::{FromModel, RedactedText},
};
use async_trait::async_trait;
use serde_json::Value;

/// The club's OpenAI-compatible model endpoint.
#[async_trait]
pub trait Model: Send + Sync {
    /// Fails with the reason if [`complete`](Self::complete) would send nothing now.
    fn ready(&self) -> Result<()> {
        Ok(())
    }

    /// Whether a question waits because the model is still starting, as far as anyone can tell. For
    /// telling the person who waits.
    fn is_waking(&self) -> bool {
        false
    }

    /// One completion. The endpoint sleeps when idle, so the first call can take minutes; callers
    /// show something useful meanwhile. `ErrorKind::Unavailable` means the model can't be used now.
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelRequest {
    pub messages: Vec<ModelMessage>,
    pub output: OutputFormat,
    pub max_tokens: u32,
}

/// A request holds only [`RedactedText`] and what the model itself wrote, so unredacted text cannot
/// be sent by mistake. The schemas are free JSON: they are made in code, never from data. Only
/// `dobby-app`'s `agent` makes requests (tested).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelMessage {
    System(RedactedText),
    User(RedactedText),
    /// The model's own earlier answer.
    Assistant(FromModel),
    /// The model's own request to call tools, sent back in the next turn.
    ToolCalls(Vec<ModelToolCall>),
    ToolResult {
        call_id: String,
        content: RedactedText,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum OutputFormat {
    Text,
    /// Constrained decoding to a JSON Schema. Still validate the answer.
    Json {
        name: &'static str,
        schema: Value,
    },
    /// Calls to these tools, with strict arguments. The endpoint is told to call at least one.
    Tools(Vec<ToolDefinition>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema of the arguments. It is strict: every object has `additionalProperties: false`
    /// and lists all its properties in `required`. One that people may leave out also allows `null`,
    /// which the tool gets as not given. A test holds every tool to this.
    pub parameters: Value,
}

/// Untrusted: check arguments, and restore placeholders only through the request's
/// `RedactionScope`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelReply {
    /// Empty if the model said nothing: it is awake, but that answer is no use.
    pub text: FromModel,
    pub tool_calls: Vec<ModelToolCall>,
    /// The answer stopped at `max_tokens`.
    pub cut_off: bool,
    pub tokens: TokenUse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelToolCall {
    pub id: String,
    pub name: String,
    /// JSON text, as the model wrote it.
    pub arguments: FromModel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUse {
    pub input: u32,
    pub output: u32,
}
