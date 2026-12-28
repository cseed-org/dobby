//! Anthropic's Messages API: <https://platform.claude.com/docs/en/api/messages/create>.

use super::Thinking;
use dobby_core::{
    ports::model::{
        ModelMessage, ModelReply, ModelRequest, ModelToolCall, OutputFormat, TokenUse,
        ToolDefinition,
    },
    redaction::FromModel,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub const VERSION: &str = "2026-10-21";
/// Newer models can't be forced to call a tool, so they are told to.
const CALL_A_TOOL: &str = "Answer only by calling one of the tools, never in plain text.";
/// What one request may have with `strict`, for models up to 5.5. Later ones allow more:
/// <https://platform.claude.com/docs/en/build-with-claude/structured-outputs/earlier-models>.
const STRICT_TOOLS: usize = 20;
const STRICT_CHOICES: usize = 16;
/// Refused in a schema. Dobby checks these things in the answer itself.
const REFUSED: [&str; 7] = [
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "maxItems",
    "uniqueItems",
];

pub fn body(name: &str, thinking: Thinking, request: &ModelRequest) -> Value {
    let mut rules: Vec<&str> = vec![];
    let mut messages: Vec<Value> = vec![];
    for message in &request.messages {
        match message {
            ModelMessage::System(text) => rules.push(text.as_str()),
            ModelMessage::User(text) => messages.push(said("user", &json!(text.as_str()))),
            ModelMessage::Assistant(text) => {
                messages.push(said("assistant", &json!(text.as_str())));
            }
            ModelMessage::ToolCalls(calls) => {
                let call = |call: &ModelToolCall| {
                    let input: Value =
                        serde_json::from_str(call.arguments.as_str()).unwrap_or(json!({}));
                    json!({"type": "tool_use", "id": call.id, "name": call.name, "input": input})
                };
                messages.push(said("assistant", &calls.iter().map(call).collect()));
            }
            ModelMessage::ToolResult { call_id, content } => {
                let result = json!({
                    "type": "tool_result", "tool_use_id": call_id, "content": content.as_str(),
                });
                add_result(&mut messages, result);
            }
        }
    }
    let mut body = json!({
        "model": name,
        "messages": messages,
        "max_tokens": request.max_tokens.saturating_add(thinking.room()),
    });
    if thinking == Thinking::Off {
        body["output_config"] = json!({"effort": "low"});
    }
    match &request.output {
        OutputFormat::Json { schema, .. } => {
            body["output_config"]["format"] =
                json!({"type": "json_schema", "schema": fitting(schema)});
        }
        OutputFormat::Tools(offered) if !offered.is_empty() => {
            rules.push(CALL_A_TOOL);
            body["tools"] = tools(offered);
        }
        OutputFormat::Text | OutputFormat::Tools(_) => {}
    }
    if !rules.is_empty() {
        body["system"] = json!(rules.join("\n"));
    }
    body
}

fn said(role: &str, content: &Value) -> Value {
    json!({"role": role, "content": content})
}

/// The results of calls that were made together have to come together.
fn add_result(messages: &mut Vec<Value>, result: Value) {
    if let Some(last) = messages.last_mut()
        && last["role"] == "user"
        && let Some(results) = last["content"].as_array_mut()
    {
        results.push(result);
    } else {
        messages.push(said("user", &json!([result])));
    }
}

/// Strict as far as the limits go. Without `strict` the model gets the same schema, and the tools check
/// their arguments anyway.
fn tools(offered: &[ToolDefinition]) -> Value {
    let (mut strict_tools, mut strict_choices) = (0, 0);
    let tool = |tool: &ToolDefinition| {
        let schema = fitting(&tool.parameters);
        let choices = strict_choices + choices(&schema);
        let mut described =
            json!({"name": tool.name, "description": tool.description, "input_schema": schema});
        if strict_tools < STRICT_TOOLS && choices <= STRICT_CHOICES {
            (strict_tools, strict_choices) = (strict_tools + 1, choices);
            described["strict"] = json!(true);
        }
        described
    };
    offered.iter().map(tool).collect()
}

/// How many fields may have one of several types, such as text or null.
fn choices(schema: &Value) -> usize {
    let own = usize::from(schema["type"].is_array() || schema["anyOf"].is_array());
    own + inner(schema).map(choices).sum::<usize>()
}

fn inner(schema: &Value) -> impl Iterator<Item = &Value> {
    let named = ["properties", "$defs"].into_iter().filter_map(|part| schema[part].as_object());
    let either = schema["anyOf"].as_array().into_iter().flatten();
    named.flat_map(Map::values).chain(either).chain(schema.get("items"))
}

/// The schema without what the API refuses.
fn fitting(schema: &Value) -> Value {
    let Some(parts) = schema.as_object() else { return schema.clone() };
    if let (Some(kinds), Some(allowed)) = (schema["type"].as_array(), schema["enum"].as_array()) {
        return fitting(&one_kind_each(parts, kinds, allowed));
    }
    let fit = |(name, part): (&String, &Value)| {
        let part = match (&**name, part) {
            (refused, _) if REFUSED.contains(&refused) => return None,
            ("minItems", least) => json!(least.as_u64().unwrap_or_default().min(1)),
            ("items", item) => fitting(item),
            ("properties" | "$defs", Value::Object(all)) => {
                all.iter().map(|(name, part)| (name.clone(), fitting(part))).collect()
            }
            ("anyOf", Value::Array(all)) => all.iter().map(fitting).collect(),
            _ => part.clone(),
        };
        Some((name.clone(), part))
    };
    parts.iter().filter_map(fit).collect()
}

/// The API wants no list of types beside `enum`, so each type gets a branch of its own.
fn one_kind_each(parts: &Map<String, Value>, kinds: &[Value], allowed: &[Value]) -> Value {
    let branch = |kind: &Value| {
        let is_of_kind = |value: &&Value| match kind.as_str() {
            Some("string") => value.is_string(),
            Some("integer" | "number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            _ => false,
        };
        let values: Vec<_> = allowed.iter().filter(is_of_kind).collect();
        if values.is_empty() {
            json!({"type": kind})
        } else {
            json!({"type": kind, "enum": values})
        }
    };
    let mut whole = parts.clone();
    whole.remove("type");
    whole.remove("enum");
    whole.insert("anyOf".into(), kinds.iter().map(branch).collect());
    whole.into()
}

// Without `Debug`: these hold what the model wrote.
#[derive(Deserialize)]
pub struct Message {
    #[serde(default)]
    content: Vec<Block>,
    stop_reason: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// Such as its thoughts. Dobby never sends an answer with tools back, which is the only time they
    /// have to go along.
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
pub fn read(message: Message) -> ModelReply {
    let usage = message.usage.unwrap_or_default();
    let tokens = TokenUse { input: usage.input_tokens, output: usage.output_tokens };
    let reason = message.stop_reason.as_deref();
    if matches!(reason, Some("refusal" | "schema_enforcement_failed")) {
        tracing::warn!(reason, "the model gave no answer");
        return ModelReply { tokens, ..ModelReply::default() };
    }
    let (mut text, mut tool_calls) = (String::new(), vec![]);
    for block in message.content {
        match block {
            Block::Text { text: part } => text.push_str(&part),
            // For any other reason the call may be cut off, and still look whole.
            Block::ToolUse { id, name, input } if reason == Some("tool_use") => {
                let arguments = FromModel::received(input.to_string());
                tool_calls.push(ModelToolCall { id, name, arguments });
            }
            Block::ToolUse { .. } | Block::Other => {}
        }
    }
    ModelReply {
        text: FromModel::received(text.trim()),
        tool_calls,
        cut_off: matches!(reason, Some("max_tokens" | "model_context_window_exceeded")),
        tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schema_loses_only_what_is_refused() {
        let pair = json!({"type": "array", "items": {"type": "integer", "minimum": 1},
            "minItems": 2, "maxItems": 2});
        let schema = json!({
            "type": "object",
            // A field may have the name of a rule.
            "properties": {"pairs": pair, "maximum": {"anyOf": [{"type": "number", "multipleOf": 2}]}},
            "required": ["pairs", "maximum"],
            "additionalProperties": false,
        });
        let expected = json!({
            "type": "object",
            "properties": {
                "pairs": {"type": "array", "items": {"type": "integer"}, "minItems": 1},
                "maximum": {"anyOf": [{"type": "number"}]},
            },
            "required": ["pairs", "maximum"],
            "additionalProperties": false,
        });
        assert_eq!(fitting(&schema), expected);
    }

    #[test]
    fn tools_are_strict_until_a_limit_is_reached() {
        let text_or_null = json!({"type": ["string", "null"]});
        let tool = |fields: usize| {
            let fields: Map<_, _> =
                (0..fields).map(|number| (number.to_string(), text_or_null.clone())).collect();
            let parameters = json!({"type": "object", "properties": fields});
            ToolDefinition { name: "lookup", description: "Looks up", parameters }
        };
        let strict = |offered: &[ToolDefinition]| -> Vec<bool> {
            let tools = tools(offered);
            tools.as_array().unwrap().iter().map(|tool| tool["strict"] == true).collect()
        };
        assert_eq!(strict(&[tool(10), tool(7), tool(6), tool(1)]), [true, false, true, false]);
        let many = strict(&vec![tool(0); 21]);
        assert_eq!(many.iter().filter(|strict| **strict).count(), 20);
    }

    #[test]
    fn a_named_value_or_none_has_a_branch_for_each() {
        let list = json!({"type": ["string", "null"], "enum": ["a", null], "description": "d"});
        let fitted = fitting(&json!({"type": "object", "properties": {"calendar": list}}));
        let branches = json!([{"type": "string", "enum": ["a"]}, {"type": "null"}]);
        let calendar = json!({"description": "d", "anyOf": branches});
        assert_eq!(fitted, json!({"type": "object", "properties": {"calendar": calendar}}));
        assert_eq!(choices(&fitted), 1);
    }
}
