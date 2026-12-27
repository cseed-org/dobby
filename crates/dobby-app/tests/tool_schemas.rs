//! What every registered tool and command must have: strict schemas, which endpoints insist on, and a limit.
#![allow(clippy::unwrap_used)]

use dobby_app::{Registry, features};
use dobby_core::access::AccessLevel;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// What is wrong with it, with the place.
fn wrong(schema: &Value, place: &str, found: &mut Vec<String>) {
    if let Some(fields) = schema.get("properties").and_then(Value::as_object) {
        let names: BTreeSet<&str> = fields.keys().map(String::as_str).collect();
        let required = schema["required"].as_array().into_iter().flatten();
        if required.filter_map(Value::as_str).collect::<BTreeSet<_>>() != names {
            found.push(format!("{place}: `required` must list every property"));
        }
        for (name, field) in fields {
            wrong(field, &format!("{place}.{name}"), found);
        }
    }
    let kinds = &schema["type"];
    let is_object =
        kinds == "object" || kinds.as_array().is_some_and(|all| all.contains(&json!("object")));
    if is_object && schema["additionalProperties"] != false {
        found.push(format!("{place}: needs `additionalProperties: false`"));
    }
    if let Some(items) = schema.get("items") {
        wrong(items, &format!("{place}[]"), found);
    }
    for part in ["anyOf", "$defs"] {
        let parts: Vec<&Value> = match schema.get(part) {
            Some(Value::Array(parts)) => parts.iter().collect(),
            Some(Value::Object(parts)) => parts.values().collect(),
            _ => vec![],
        };
        parts.into_iter().for_each(|it| wrong(it, &format!("{place}.{part}"), found));
    }
}

fn wrong_with(name: &str, parameters: &Value) -> Vec<String> {
    let mut found = vec![];
    let is_allowed =
        |letter: char| letter.is_ascii_alphanumeric() || letter == '_' || letter == '-';
    if name.is_empty() || name.len() > 64 || !name.chars().all(is_allowed) {
        found.push(format!("{name}: not a name that endpoints take"));
    }
    // Chat offers a tool of its own with this name.
    if name == "ask" {
        found.push("ask: the name is taken".into());
    }
    if parameters["type"] != "object" || !parameters["properties"].is_object() {
        found.push(format!("{name}: must be an object with `properties`"));
    }
    wrong(parameters, name, &mut found);
    found
}

#[test]
fn every_tool_has_a_strict_schema() {
    let registry = Registry::new(&features::all()).unwrap();
    let tools = registry.tool_definitions(AccessLevel::Leadership);
    let found: Vec<_> =
        tools.iter().flat_map(|tool| wrong_with(tool.name, &tool.parameters)).collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Few tools may be registered yet, so the check itself is checked.
#[test]
fn a_loose_schema_is_noticed() {
    let object = |fields: Value, required: Value| {
        json!({
            "type": "object",
            "properties": fields,
            "required": required,
            "additionalProperties": false,
        })
    };
    let text = json!({"type": "string"});
    let optional = json!({"type": ["string", "null"]});
    let good = object(json!({"title": text, "room": optional}), json!(["title", "room"]));
    assert_eq!(wrong_with("create_event", &good), [""; 0]);
    assert_eq!(wrong_with("no_fields", &object(json!({}), json!([]))), [""; 0]);

    let missing = object(json!({"title": text, "room": optional}), json!(["title"]));
    let mut open = good.clone();
    open.as_object_mut().unwrap().remove("additionalProperties");
    let list = json!({"type": "array", "items": missing});
    let either = json!({"anyOf": [open, {"type": "null"}]});
    for bad in [
        json!({}),
        missing,
        open,
        object(json!({"list": list}), json!(["list"])),
        object(json!({"either": either}), json!(["either"])),
    ] {
        assert_eq!(wrong_with("tool", &bad).len(), 1, "{bad}");
    }
    for name in ["", "ask", "create event", "a.b", &"a".repeat(65)] {
        assert_eq!(wrong_with(name, &good).len(), 1, "{name}");
    }
}

#[test]
fn every_command_has_a_limit_for_each_person() {
    let commands = features::all().into_iter().flat_map(|feature| feature.commands());
    let free: Vec<_> =
        commands.filter(|spec| !spec.is_counted).map(|spec| spec.command.name).collect();
    // `/help` asks nobody, and `/ask` counts with the questions in chat.
    assert_eq!(BTreeSet::from_iter(free), ["ask", "help"].map(String::from).into());
}
