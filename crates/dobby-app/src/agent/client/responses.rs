//! OpenAI's Responses API: <https://developers.openai.com/api/docs/guides/migrate-to-responses>.

use super::{CONTEXT, ROOM_TO_THINK, Thinking};
use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{
        ModelMessage, ModelReply, ModelRequest, ModelToolCall, OutputFormat, TokenUse,
        ToolDefinition,
    },
    redaction::FromModel,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn body(name: &str, thinking: Thinking, request: &ModelRequest) -> Value {
    let input: Vec<_> = request.messages.iter().flat_map(items).collect();
    let mut body = json!({
        "model": name,
        "input": input,
        "max_output_tokens": request.max_tokens.saturating_add(ROOM_TO_THINK),
        // Otherwise it is kept for a month, to be fetched again.
        "store": false,
    });
    if thinking == Thinking::Off {
        body["reasoning"] = json!({"effort": "low"});
    }
    match &request.output {
        OutputFormat::Json { name, schema } => {
            let format =
                json!({"type": "json_schema", "name": name, "schema": schema, "strict": true});
            body["text"] = json!({"format": format});
        }
        OutputFormat::Tools(tools) if !tools.is_empty() => {
            let tool = |tool: &ToolDefinition| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                    "strict": true,
                })
            };
            body["tools"] = tools.iter().map(tool).collect();
            body["tool_choice"] = json!("required");
        }
        OutputFormat::Text | OutputFormat::Tools(_) => {}
    }
    body
}

fn items(message: &ModelMessage) -> Vec<Value> {
    let said = |role: &str, text: &str| vec![json!({"role": role, "content": text})];
    match message {
        ModelMessage::System(text) => said("developer", text.as_str()),
        ModelMessage::User(text) => said("user", text.as_str()),
        ModelMessage::Assistant(text) => said("assistant", text.as_str()),
        ModelMessage::ToolCalls(calls) => {
            let call = |call: &ModelToolCall| {
                json!({
                    "type": "function_call",
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": call.arguments.as_str(),
                })
            };
            calls.iter().map(call).collect()
        }
        ModelMessage::ToolResult { call_id, content } => {
            let output = content.as_str();
            vec![json!({"type": "function_call_output", "call_id": call_id, "output": output})]
        }
    }
}

// Without `Debug`: these hold what the model wrote.
#[derive(Deserialize)]
pub struct Response {
    status: String,
    incomplete_details: Option<Incomplete>,
    #[serde(default)]
    output: Vec<Item>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Incomplete {
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Item {
    Message {
        #[serde(default)]
        content: Vec<Part>,
        phase: Option<String>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    /// Such as its thoughts, which are encrypted.
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part {
    OutputText {
        text: String,
    },
    Refusal {},
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Usage {
    input_tokens: u32,
    output_tokens: u32,
}

/// Without an answer there is an empty one, as from every other model that has nothing to say.
pub fn read(response: Response) -> Result<ModelReply> {
    let usage = response.usage.unwrap_or_default();
    let tokens = TokenUse { input: usage.input_tokens, output: usage.output_tokens };
    let reason = response.incomplete_details.and_then(|details| details.reason);
    let cut_off = match (&*response.status, reason.as_deref()) {
        ("completed", _) => false,
        ("incomplete", Some("max_output_tokens")) => true,
        ("incomplete", _) => {
            tracing::warn!("the provider stopped the model's answer");
            return Ok(ModelReply { tokens, ..ModelReply::default() });
        }
        _ => return Err(Error::new(ErrorKind::Unavailable, CONTEXT)),
    };
    let (mut text, mut tool_calls) = (String::new(), vec![]);
    for item in response.output {
        match item {
            // What it says on the way to its answer.
            Item::Message { phase: Some(phase), .. } if phase == "commentary" => {}
            Item::Message { content, .. } => {
                for part in content {
                    match part {
                        Part::OutputText { text: part } => text.push_str(&part),
                        Part::Refusal {} => {
                            tracing::warn!("the model refused to answer");
                            return Ok(ModelReply { tokens, ..ModelReply::default() });
                        }
                        Part::Other => {}
                    }
                }
            }
            // The arguments of a call may be cut off too, and still look whole.
            Item::FunctionCall { call_id: id, name, arguments } if !cut_off => {
                let arguments = FromModel::received(arguments);
                tool_calls.push(ModelToolCall { id, name, arguments });
            }
            Item::FunctionCall { .. } | Item::Other => {}
        }
    }
    Ok(ModelReply { text: FromModel::received(text.trim()), tool_calls, cut_off, tokens })
}
