//! What the schemas of tools and structured answers may hold, so that every provider takes them: OpenAI,
//! Anthropic and vLLM. The rules are in
//! <https://developers.openai.com/api/docs/guides/structured-outputs> and
//! <https://platform.claude.com/docs/en/build-with-claude/structured-outputs/schema-rules>.

use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Known to OpenAI, and either to Anthropic too or left out for it by Dobby's client.
const KNOWN: [&str; 17] = [
    "$defs",
    "$ref",
    "additionalProperties",
    "anyOf",
    "description",
    "enum",
    "format",
    "items",
    "maxItems",
    "maxLength",
    "maximum",
    "minItems",
    "minLength",
    "minimum",
    "properties",
    "required",
    "type",
];
const FORMATS: [&str; 9] =
    ["date-time", "time", "date", "duration", "email", "hostname", "ipv4", "ipv6", "uuid"];
const DEEPEST: usize = 10;

/// What is wrong with a schema and its name, with the places.
pub fn wrong(name: &str, schema: &Value) -> Vec<String> {
    let mut found = vec![];
    let is_allowed =
        |letter: char| letter.is_ascii_alphanumeric() || letter == '_' || letter == '-';
    if name.is_empty() || name.len() > 64 || !name.chars().all(is_allowed) {
        found.push(format!("{name}: not a name that providers take"));
    }
    if schema["type"] != "object" || !schema["properties"].is_object() {
        found.push(format!("{name}: must be an object with `properties`"));
    }
    look(schema, name, 1, &mut found);
    found
}

fn look(schema: &Value, place: &str, depth: usize, found: &mut Vec<String>) {
    let mut note = |what: &str| found.push(format!("{place}: {what}"));
    let Some(parts) = schema.as_object() else { return note("is not an object") };
    for part in parts.keys().filter(|part| !KNOWN.contains(&part.as_str())) {
        note(&format!("`{part}` is not known everywhere"));
    }
    if depth > DEEPEST {
        note("is too deep");
    }
    let kinds = &schema["type"];
    let has = |part: &str| parts.contains_key(part);
    if has("anyOf") == has("type") && !has("$ref") {
        note("needs either `type` or `anyOf`");
    }
    // Anthropic's rules name only this form.
    if has("enum") && kinds.is_array() {
        note("has several types beside `enum`: use `anyOf`");
    }
    if has("format") && !FORMATS.iter().any(|format| schema["format"] == *format) {
        note("has an unknown `format`");
    }
    let may_be = |kind: &str| {
        kinds == kind || kinds.as_array().is_some_and(|all| all.contains(&json!(kind)))
    };
    if may_be("object") {
        if schema["additionalProperties"] != false {
            note("needs `additionalProperties: false`");
        }
        let fields = schema["properties"].as_object().into_iter().flat_map(|all| all.keys());
        let required =
            schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str);
        if required.collect::<BTreeSet<_>>() != fields.map(String::as_str).collect() {
            note("`required` must list every property");
        }
    }
    if may_be("array") && !has("items") {
        note("needs `items`");
    }
    for part in ["properties", "$defs"] {
        for (name, inner) in schema[part].as_object().into_iter().flatten() {
            look(inner, &format!("{place}.{name}"), depth + 1, found);
        }
    }
    for inner in schema["anyOf"].as_array().into_iter().flatten() {
        look(inner, &format!("{place}.anyOf"), depth, found);
    }
    if let Some(items) = schema.get("items") {
        look(items, &format!("{place}[]"), depth + 1, found);
    }
}
