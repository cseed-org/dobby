//! What every registered tool and command must have: strict schemas, which endpoints insist on, and a limit.
#![allow(clippy::unwrap_used)]

use dobby_app::{Registry, features};
use dobby_core::access::AccessLevel;
use dobby_testkit::schemas;
use serde_json::{Value, json};

fn wrong_with(name: &str, parameters: &Value) -> Vec<String> {
    let mut found = schemas::wrong(name, parameters);
    // Chat offers a tool of its own with this name.
    if name == "ask" {
        found.push("ask: the name is taken".into());
    }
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
        json!({"type": "array", "items": text}),
        object(json!({"kind": {"enum": ["a", "b"]}}), json!(["kind"])),
        object(json!({"kind": {"type": ["string", "null"], "enum": ["a", null]}}), json!(["kind"])),
        object(json!({"size": {"type": "integer", "multipleOf": 2}}), json!(["size"])),
        object(json!({"day": {"type": "string", "format": "day"}}), json!(["day"])),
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
    // It asks nobody.
    assert_eq!(free, ["help"]);
}
