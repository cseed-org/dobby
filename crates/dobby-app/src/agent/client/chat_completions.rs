//! OpenAI's chat completions, as vLLM and most other servers speak them: the club's own on Modal.

use super::{ROOM_TO_THINK, Thinking};
use dobby_core::{
    ports::model::{
        ModelMessage, ModelReply, ModelRequest, ModelToolCall, OutputFormat, TokenUse,
        ToolDefinition,
    },
    redaction::FromModel,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn body(name: &str, thinking: Thinking, request: &ModelRequest) -> Value {
    let room = if thinking == Thinking::On { ROOM_TO_THINK } else { 0 };
    let messages: Vec<_> = request.messages.iter().map(message).collect();
    let mut body = json!({
        "model": name,
        "messages": messages,
        "max_tokens": request.max_tokens.saturating_add(room),
    });
    if thinking == Thinking::Off {
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    match &request.output {
        OutputFormat::Json { name, schema } => {
            body["temperature"] = json!(0);
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": name, "schema": schema, "strict": true},
            });
        }
        OutputFormat::Tools(tools) if !tools.is_empty() => {
            let tool = |tool: &ToolDefinition| {
                json!({"type": "function", "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                    "strict": true,
                }})
            };
            body["temperature"] = json!(0);
            body["tools"] = tools.iter().map(tool).collect();
            body["tool_choice"] = json!("required");
        }
        OutputFormat::Text | OutputFormat::Tools(_) => {}
    }
    body
}

fn message(message: &ModelMessage) -> Value {
    match message {
        ModelMessage::System(text) => json!({"role": "system", "content": text.as_str()}),
        ModelMessage::User(text) => json!({"role": "user", "content": text.as_str()}),
        ModelMessage::Assistant(text) => json!({"role": "assistant", "content": text.as_str()}),
        ModelMessage::ToolCalls(calls) => {
            let call = |call: &ModelToolCall| {
                let (name, arguments) = (&call.name, call.arguments.as_str());
                let function = json!({"name": name, "arguments": arguments});
                json!({"id": call.id, "type": "function", "function": function})
            };
            let calls: Vec<_> = calls.iter().map(call).collect();
            json!({"role": "assistant", "content": null, "tool_calls": calls})
        }
        ModelMessage::ToolResult { call_id, content } => {
            json!({"role": "tool", "tool_call_id": call_id, "content": content.as_str()})
        }
    }
}

// Without `Debug`: these hold what the model wrote.
#[derive(Deserialize)]
pub struct Completion {
    choices: Vec<Choice>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Answer,
    finish_reason: Option<String>,
}

impl Completion {
    /// Whether the model thinks aloud, or gets cut off while it does. `None` without an answer, which
    /// says nothing about thinking.
    pub fn thinks(&self) -> Option<bool> {
        let thinks = |choice: &Choice| {
            let Answer { content, reasoning, reasoning_content, .. } = &choice.message;
            let has_tag = content.as_deref().is_some_and(|text| text.contains("think>"));
            let is_given = |text: &Option<String>| text.as_deref().is_some_and(|it| !it.is_empty());
            has_tag || is_given(reasoning) || is_given(reasoning_content) || choice.is_cut_off()
        };
        (!self.choices.is_empty()).then(|| self.choices.iter().any(thinks))
    }
}

impl Choice {
    fn is_cut_off(&self) -> bool {
        self.finish_reason.as_deref() == Some("length")
    }
}

#[derive(Deserialize)]
struct Answer {
    content: Option<String>,
    tool_calls: Option<Vec<Call>>,
    /// Where servers put thoughts that they took out of the answer.
    reasoning: Option<String>,
    reasoning_content: Option<String>,
}

#[derive(Deserialize)]
struct Call {
    #[serde(default)]
    id: String,
    function: Function,
}

#[derive(Deserialize)]
struct Function {
    name: String,
    #[serde(default)]
    arguments: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
}

/// An empty answer is an answer too. As an error it would look as if the model were away, and a job
/// would wait for it to come back.
pub fn read(completion: Completion, thinking: Thinking) -> ModelReply {
    let Some(choice) = completion.choices.into_iter().next() else {
        return ModelReply::default();
    };
    let cut_off = choice.is_cut_off();
    let content = choice.message.content.unwrap_or_default();
    let is_thought = cut_off && thinking == Thinking::On && !content.contains("</think>");
    let content = if is_thought { "" } else { without_thoughts(&content) };
    let tool_calls = choice.message.tool_calls.unwrap_or_default().into_iter().map(|call| {
        let arguments = FromModel::received(call.function.arguments);
        ModelToolCall { id: call.id, name: call.function.name, arguments }
    });
    let usage = completion.usage.unwrap_or_default();
    ModelReply {
        text: FromModel::received(content),
        tool_calls: tool_calls.collect(),
        cut_off,
        tokens: TokenUse { input: usage.prompt_tokens, output: usage.completion_tokens },
    }
}

/// Some models think aloud first, and not every server takes that out of the answer. Often the
/// opening tag is missing.
fn without_thoughts(text: &str) -> &str {
    match text.split_once("</think>") {
        Some((_, answer)) => answer.trim(),
        None if text.trim_start().starts_with("<think>") => "",
        None => text.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thoughts_are_not_part_of_the_answer() {
        for (text, answer) in [
            (" pong\n", "pong"),
            ("<think>hm</think>\n\npong", "pong"),
            ("hm, so\n</think>pong", "pong"),
            ("<think>hm, so", ""),
        ] {
            assert_eq!(without_thoughts(text), answer);
        }
    }
}
