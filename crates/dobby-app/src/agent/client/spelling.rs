//! Some models change the capitals of a value that the schema names. Claude 5.5 and older do
//! (<https://platform.claude.com/docs/en/build-with-claude/structured-outputs/earlier-models>), and
//! the whole answer would be thrown away for it and paid for twice.

use dobby_core::{
    ports::model::{ModelReply, OutputFormat},
    redaction::FromModel,
};
use serde_json::Value;

/// Gives each such value the capitals of the schema. Everything else stays as the model wrote it.
pub fn correct(reply: &mut ModelReply, output: &OutputFormat) {
    match output {
        OutputFormat::Json { schema, .. } => correct_text(&mut reply.text, schema),
        OutputFormat::Tools(tools) => {
            for call in &mut reply.tool_calls {
                if let Some(tool) = tools.iter().find(|tool| tool.name == call.name) {
                    correct_text(&mut call.arguments, &tool.parameters);
                }
            }
        }
        OutputFormat::Text => {}
    }
}

fn correct_text(text: &mut FromModel, schema: &Value) {
    let Ok(mut answer) = serde_json::from_str(text.as_str()) else { return };
    if correct_value(&mut answer, schema) {
        *text = FromModel::received(answer.to_string());
    }
}

/// Whether anything changed.
fn correct_value(value: &mut Value, schema: &Value) -> bool {
    let mut has_changed = false;
    if let (Some(said), Some(allowed)) = (value.as_str(), schema["enum"].as_array())
        && !allowed.contains(value)
    {
        let is_meant =
            |one: &&Value| one.as_str().is_some_and(|one| one.eq_ignore_ascii_case(said));
        if let Some(meant) = allowed.iter().find(is_meant) {
            *value = meant.clone();
            has_changed = true;
        }
    }
    for branch in schema["anyOf"].as_array().into_iter().flatten() {
        has_changed |= correct_value(value, branch);
    }
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                has_changed |= correct_value(field, &schema["properties"][name]);
            }
        }
        Value::Array(items) => {
            for item in items {
                has_changed |= correct_value(item, &schema["items"]);
            }
        }
        _ => {}
    }
    has_changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_capitals_of_a_named_value_are_corrected() {
        let kind = json!({"type": "string", "enum": ["read", "Change"]});
        let schema = json!({"type": "object", "properties": {
            "lane": kind,
            "tools": {"type": "array", "items": kind},
            "maybe": {"anyOf": [kind, {"type": "null"}]},
            "title": {"type": "string"},
        }});
        let corrected = |answer: &str| {
            let mut text = FromModel::received(answer);
            correct_text(&mut text, &schema);
            text.as_str().to_owned()
        };
        let answer = r#"{"lane":"READ","tools":["change","read"],"maybe":"Read","title":"READ"}"#;
        let fixed: Value = serde_json::from_str(&corrected(answer)).unwrap();
        let expected =
            json!({"lane": "read", "tools": ["Change", "read"], "maybe": "read", "title": "READ"});
        assert_eq!(fixed, expected);
        for same in [r#"{ "lane": "reads", "maybe": null }"#, r#"{"lane": "RE"#, "plain"] {
            assert_eq!(corrected(same), same);
        }
    }
}
