//! Tries the model as Dobby uses it, for `setup` and `doctor`: a server can list its models and still
//! refuse what Dobby asks of it.

use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{Model, ModelMessage, ModelReply, ModelRequest, OutputFormat, ToolDefinition},
    redaction::RedactedText,
};
use serde::Deserialize;
use serde_json::json;

const TOOL: &str = "check";
/// Room for a model that thinks first.
const MAX_TOKENS: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelCheck {
    Ready,
    /// The server refuses even a plain question.
    Refused,
    /// Without tools, Dobby can't look anything up.
    NoTools,
    /// Without JSON in a given form, Dobby can't choose what to do or take notes.
    NoJson,
    /// It used up its answer, most likely by thinking.
    CutOff,
}

#[derive(Deserialize)]
struct Answer {
    ready: bool,
}

/// Three small questions, all fixed. An endpoint that doesn't answer is an error.
pub async fn try_model(model: &dyn Model) -> Result<ModelCheck> {
    let question = RedactedText::fixed("Answer with the word ready.");
    match ask(model, question, OutputFormat::Text).await? {
        None => return Ok(ModelCheck::Refused),
        Some(reply) if reply.cut_off => return Ok(ModelCheck::CutOff),
        // The client takes this for an answer. Here it means that nothing can be said about the model.
        Some(reply) if reply.text.as_str().is_empty() => {
            return Err(Error::new(ErrorKind::Unavailable, "trying the model: an empty answer"));
        }
        Some(_) => {}
    }

    let nothing = json!({
        "type": "object", "properties": {}, "required": [], "additionalProperties": false,
    });
    let tool = ToolDefinition { name: TOOL, description: "Checks the tools.", parameters: nothing };
    let question = RedactedText::fixed("Call the tool `check`.");
    match ask(model, question, OutputFormat::Tools(vec![tool])).await? {
        Some(reply) if reply.tool_calls.iter().any(|call| call.name == TOOL) => {}
        Some(reply) if reply.cut_off => return Ok(ModelCheck::CutOff),
        _ => return Ok(ModelCheck::NoTools),
    }

    let schema = json!({
        "type": "object",
        "properties": {"ready": {"type": "boolean"}},
        "required": ["ready"],
        "additionalProperties": false,
    });
    let question = RedactedText::fixed("Answer with JSON in which `ready` is true.");
    Ok(match ask(model, question, OutputFormat::Json { name: TOOL, schema }).await? {
        Some(reply) if reply.cut_off => ModelCheck::CutOff,
        Some(reply)
            if serde_json::from_str::<Answer>(reply.text.as_str())
                .is_ok_and(|answer| answer.ready) =>
        {
            ModelCheck::Ready
        }
        _ => ModelCheck::NoJson,
    })
}

/// `None` when the server refuses the request itself.
async fn ask(
    model: &dyn Model,
    question: RedactedText,
    output: OutputFormat,
) -> Result<Option<ModelReply>> {
    let messages = vec![ModelMessage::User(question)];
    match model.complete(&ModelRequest { messages, output, max_tokens: MAX_TOKENS }).await {
        Ok(reply) => Ok(Some(reply)),
        // What the client makes of a 400.
        Err(error) if error.kind() == ErrorKind::Internal => Ok(None),
        Err(error) => Err(error),
    }
}
