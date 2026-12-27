//! What to do with a request in someone's own words. The router picks a lane; the selector picks a
//! tool in it. Both see only what the asker wrote, never other people's text or a tool's result. Code
//! runs the tool and renders its answer, which the model never sees.

use super::{ask, extract::fields, in_voice, no_answer};
use crate::{App, Caller, tool::Effect};
use dobby_core::{
    Result,
    ports::model::{ModelMessage, ModelRequest, OutputFormat, ToolDefinition},
    redaction::{Audience, RedactedText, RedactionScope},
};
use serde::Deserialize;
use serde_json::{Value, json};

/// More would make the model choose worse.
const MAX_TOOLS: usize = 7;
const MAX_QUESTION_CHARS: usize = 500;

const ROUTER: &str = "Decide what a request to Dobby, a Discord bot of a student club, needs.\n\
    read: a tool under \"read\" looks up the answer.\n\
    change: they ask for something to be made, changed, posted or removed, and a tool under \
    \"change\" does that.\n\
    clarify: they want such a tool, but it is unclear which thing they mean.\n\
    chat: everything else, such as greetings, what Dobby can do, general questions, and anything \
    no tool does.\n\
    Only the last request counts; earlier ones explain what it refers to. List the tools that fit \
    best, at most 3, or none.";

const SELECTOR: &str = "Call the one tool that does what the last request asks, with only what the \
    person said. Earlier requests explain what it refers to; don't do them again. Give null for \
    what they didn't say, if the tool allows it. If something else that the tool needs is missing, or \
    could mean two things, don't guess: call ask instead. Something like [[email:0:1]] stands for a \
    private value: copy it exactly.";

/// Offered with every choice of tools. Without it a model asks in plain text, where code can't tell a
/// question from a claim that something was done.
const ASK: &str = "ask";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Chat,
    Read,
    Change,
    Clarify,
}

#[derive(Deserialize)]
struct Routed {
    lane: Lane,
    tools: Vec<String>,
}

/// What the selector decided. The model chose it, so the tool checks its arguments again.
pub enum Selection {
    Tool(&'static str, Value),
    /// What it has to know first.
    Question(String),
    /// More than one thing at once.
    Several,
}

/// The tools this person may use in this lane.
fn tools(app: &App, caller: Caller, lane: Lane) -> Vec<ToolDefinition> {
    let mut tools = app.registry.tool_definitions(caller.level);
    tools.retain(|tool| {
        let effect = app.registry.tool(tool.name).map(|spec| &spec.effect);
        match lane {
            Lane::Read => matches!(effect, Some(Effect::Read(_))),
            Lane::Change => matches!(effect, Some(Effect::Write(..))),
            Lane::Chat | Lane::Clarify => false,
        }
    });
    tools
}

/// The lane, and the tools to offer in it. Without tools there is only chat, and nothing to ask.
pub async fn route(
    app: &App,
    caller: Caller,
    scope: &RedactionScope,
    request: &RedactedText,
    audience: Audience,
) -> Result<(Lane, Vec<ToolDefinition>)> {
    let lanes = [("read", Lane::Read), ("change", Lane::Change)];
    let lanes = lanes.map(|(name, lane)| (name, lane, tools(app, caller, lane)));
    let mut names = vec![];
    let mut possible = vec!["chat", "clarify"];
    let mut rules = vec![RedactedText::fixed(ROUTER)];
    for (name, _, tools) in lanes.iter().filter(|(_, _, tools)| !tools.is_empty()) {
        possible.push(*name);
        rules.push(RedactedText::fixed(if *name == "read" {
            "Tools under \"read\":"
        } else {
            "Tools under \"change\":"
        }));
        for tool in tools {
            names.push(tool.name);
            let line = [tool.name, tool.description].map(RedactedText::fixed);
            rules.push(RedactedText::join(&line, ": "));
        }
    }
    if names.is_empty() {
        return Ok((Lane::Chat, vec![]));
    }
    let output = OutputFormat::Json {
        name: "route",
        schema: json!({
            "type": "object",
            "properties": {
                "lane": {"type": "string", "enum": possible},
                "tools": {"type": "array", "items": {"type": "string", "enum": names}},
            },
            "required": ["lane", "tools"],
            "additionalProperties": false,
        }),
    };
    let rules = RedactedText::join(&rules, "\n");
    let routed = fields(app, rules, request.clone(), output, 200, (scope, audience)).await;
    let routed: Routed = routed.map_err(in_voice)?;
    let Some((.., mut offered)) = lanes.into_iter().find(|(_, lane, _)| *lane == routed.lane)
    else {
        return Ok((routed.lane, vec![]));
    };
    if offered.is_empty() {
        return Ok((Lane::Chat, vec![]));
    }
    // Only this lane's tools: a tool that changes something never comes along with a question.
    offered.retain(|tool| routed.tools.iter().any(|name| name == tool.name));
    offered.truncate(MAX_TOOLS);
    // Asking is better than offering tools that it didn't name.
    let lane = if offered.is_empty() { Lane::Clarify } else { routed.lane };
    Ok((lane, offered))
}

pub async fn select(
    app: &App,
    mut offered: Vec<ToolDefinition>,
    now: RedactedText,
    scope: &RedactionScope,
    request: RedactedText,
    audience: Audience,
) -> Result<Selection> {
    offered.push(ToolDefinition {
        name: ASK,
        description: "Asks the person for what is missing or unclear",
        parameters: json!({
            "type": "object",
            "properties": {"question": {"type": "string", "description": "One short question"}},
            "required": ["question"],
            "additionalProperties": false,
        }),
    });
    let names: Vec<_> = offered.iter().map(|tool| tool.name).collect();
    let request = ModelRequest {
        messages: vec![
            ModelMessage::System(RedactedText::join(&[RedactedText::fixed(SELECTOR), now], "\n")),
            ModelMessage::User(request),
        ],
        output: OutputFormat::Tools(offered),
        max_tokens: 800,
    };
    let reply = ask(app, &request).await?;
    let call = match &reply.tool_calls[..] {
        // Plain text can claim anything, such as "Done!", so it is never shown.
        [] => return Err(no_answer()),
        [call] => call,
        _ => return Ok(Selection::Several),
    };
    let name = names.into_iter().find(|name| *name == call.name).ok_or_else(no_answer)?;
    let mut arguments = scope
        .restore_arguments(&call.arguments, audience)
        .map_err(|error| no_answer().caused_by(error))?;
    if name == ASK {
        let question = arguments["question"].as_str().map(str::trim).unwrap_or_default();
        if question.is_empty() || question.chars().count() > MAX_QUESTION_CHARS {
            return Err(no_answer());
        }
        return Ok(Selection::Question(question.to_owned()));
    }
    leave_out_nulls(&mut arguments);
    Ok(Selection::Tool(name, arguments))
}

/// A strict schema makes the model give every field, so it gives `null` for what wasn't said. This is
/// the one place that turns it into a field that isn't there, which is what tools expect.
fn leave_out_nulls(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, value| !value.is_null());
            fields.values_mut().for_each(leave_out_nulls);
        }
        Value::Array(values) => values.iter_mut().for_each(leave_out_nulls),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_field_is_not_given() {
        let mut value = json!({"a": null, "b": {"c": null, "d": 0}, "e": [{"f": null}, null, ""]});
        leave_out_nulls(&mut value);
        assert_eq!(value, json!({"b": {"d": 0}, "e": [{}, null, ""]}));
    }
}
