//! Slash commands, button presses and forms: what people do, and how Dobby may answer.

use super::{
    files, json,
    rest::{self, Reply, found},
    world::{
        APPLICATION, DM, DOBBY, EPHEMERAL, GUILD, LOADING, Posted, Refusal, UNKNOWN_MESSAGE, VIEW,
        World, all_components, check_body, check_components, refuse,
    },
};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

const ACKNOWLEDGED: Refusal = refuse(400, 40060, "Interaction has already been acknowledged.");
const UNKNOWN_INTERACTION: Refusal = refuse(404, 10062, "Unknown interaction");

const COMMAND: u8 = 2;
const COMPONENT: u8 = 3;
const FORM: u8 = 5;

pub struct Interaction {
    token: String,
    kind: u8,
    person: u64,
    channel: u64,
    /// Dobby has three real seconds for the first answer…
    asked: Instant,
    /// …and fifteen simulated minutes for the others.
    asked_at: Timestamp,
    /// The message with the button.
    source: Option<u64>,
    acknowledged: bool,
    /// What `@original` is.
    original: Option<u64>,
    /// The messages that answered it, in the order they were ready.
    pub answers: Vec<u64>,
    pub form: Option<Value>,
}

impl Interaction {
    fn answered(&mut self, message: u64) {
        if !self.answers.contains(&message) {
            self.answers.push(message);
        }
    }
}

/// `PUT`, `GET` and `POST` of the server's commands or of those for everywhere.
pub fn commands(
    world: &mut World,
    method: &str,
    rest: &[&str],
    body: &Value,
) -> Result<Reply, Refusal> {
    let is_global = match rest {
        ["commands"] => true,
        ["guilds", guild, "commands"] if *guild == GUILD.to_string() => false,
        _ => return Err(rest::no_route(world, method, rest)),
    };
    let new = match (method, body) {
        ("GET", _) => None,
        ("PUT", Value::Array(commands)) => Some(commands.clone()),
        ("POST", command) => {
            let known = if is_global { &world.global_commands } else { &world.commands };
            let others = known.iter().filter(|known| known["name"] != command["name"]);
            Some(others.cloned().chain([command.clone()]).collect())
        }
        _ => return Err(rest::no_route(world, method, rest)),
    };
    if let Some(mut commands) = new {
        for command in &mut commands {
            if !is_valid(command) {
                return Err(refuse(400, 50035, "Invalid Form Body"));
            }
            command["id"] = world.new_id().to_string().into();
            command["version"] = command["id"].clone();
            command["application_id"] = APPLICATION.to_string().into();
            if !is_global {
                command["guild_id"] = GUILD.to_string().into();
            }
            for (field, default) in [("type", json!(1)), ("options", json!([]))] {
                if command[field].is_null() {
                    command[field] = default;
                }
            }
            if command.get("default_member_permissions").is_none() {
                command["default_member_permissions"] = Value::Null;
            }
        }
        *(if is_global { &mut world.global_commands } else { &mut world.commands }) = commands;
    }
    let known = if is_global { &world.global_commands } else { &world.commands };
    Ok(found(if method == "POST" { known.last().cloned().into() } else { known.clone().into() }))
}

/// Discord's rules for names, descriptions, choices and the order of options, for the command and all
/// its options.
fn is_valid(command: &Value) -> bool {
    let name = command["name"].as_str().unwrap_or_default();
    let allowed = |c: char| (c.is_alphanumeric() && !c.is_uppercase()) || matches!(c, '-' | '_');
    let length = |text: &str| text.chars().count();
    let options = command["options"].as_array().map_or(&[][..], Vec::as_slice);
    let description = command["description"].as_str().unwrap_or_default();
    let choices = command["choices"].as_array().map_or(&[][..], Vec::as_slice);
    let is_choice =
        |choice: &Value| (1..=100).contains(&length(choice["name"].as_str().unwrap_or_default()));
    let names: BTreeSet<_> = options.iter().map(|option| option["name"].as_str()).collect();
    let is_optional = |option: &Value| option["required"] != true;
    (1..=32).contains(&length(name))
        && name.chars().all(allowed)
        && (1..=100).contains(&length(description))
        && options.len() <= 25
        && names.len() == options.len()
        && options.is_sorted_by_key(is_optional)
        && choices.len() <= 25
        && choices.iter().all(is_choice)
        && options.iter().all(is_valid)
}

pub fn callback(
    world: &mut World,
    id: u64,
    token: &str,
    body: &Value,
    with_response: bool,
) -> Result<Reply, Refusal> {
    let known = world.interactions.get_mut(&id).filter(|known| known.token == token);
    let known = known.ok_or(UNKNOWN_INTERACTION)?;
    if known.acknowledged {
        return Err(ACKNOWLEDGED);
    }
    if known.asked.elapsed() > Duration::from_secs(3) {
        return Err(UNKNOWN_INTERACTION);
    }
    let (channel, person, source) = (known.channel, known.person, known.source);
    let kind = body["type"].as_u64().unwrap_or_default();
    let data = &body["data"];
    let private_to =
        (data["flags"].as_u64().unwrap_or_default() & EPHEMERAL != 0).then_some(person);
    let answer = match (kind, source) {
        (4, _) => {
            check_body(data)?;
            let files = files::of_message(data, &[])?;
            let id = world.post(Posted { private_to, files, ..rest::written(data, channel) });
            (Some(id), true)
        }
        (5, _) => {
            let mut waiting = rest::written(&Value::Null, channel);
            waiting.flags = LOADING | if private_to.is_some() { EPHEMERAL } else { 0 };
            (Some(world.post(Posted { private_to, ..waiting })), false)
        }
        (6, Some(source)) => (Some(source), false),
        (7, Some(source)) => {
            rest::edit(world, source, data)?;
            (Some(source), true)
        }
        (9, _) if world.interactions[&id].kind != FORM => {
            check_form(data)?;
            (None, false)
        }
        _ => return Err(refuse(400, 50035, "Invalid Form Body")),
    };
    let known = world.interactions.get_mut(&id).unwrap();
    known.acknowledged = true;
    known.original = answer.0;
    if kind == 9 {
        known.form = Some(data.clone());
    }
    if let (Some(message), true) = answer {
        known.answered(message);
    }
    if !with_response {
        return Ok((204, None));
    }
    let resource = answer.0.map(|message| {
        json!({"type": kind, "message": json::message(world, &world.messages[&message], false)})
    });
    let interaction = json!({"id": id.to_string(), "type": world.interactions[&id].kind});
    Ok(found(json::with(json!({"interaction": interaction}), "resource", resource)))
}

fn check_form(form: &Value) -> Result<(), Refusal> {
    let fits = |text: &Value, limit| {
        text.as_str().is_some_and(|text| (1..=limit).contains(&text.chars().count()))
    };
    let parts = form["components"].as_array().map_or(&[][..], Vec::as_slice);
    let has_label = |part: &Value| part["type"] != 18 || fits(&part["label"], 45);
    if !(1..=5).contains(&parts.len())
        || !fits(&form["title"], 45)
        || !fits(&form["custom_id"], 100)
        || !parts.iter().all(has_label)
    {
        return Err(refuse(400, 50035, "Invalid Form Body"));
    }
    check_components(parts)
}

/// Later answers, which need only the interaction's token.
pub fn webhook(
    world: &mut World,
    method: &str,
    token: &str,
    rest: &[&str],
    body: &Value,
) -> Result<Reply, Refusal> {
    let known = world.interactions.iter().find(|(_, known)| known.token == token);
    let (id, known) = known.ok_or(refuse(404, 10015, "Unknown Webhook"))?;
    let (id, original, channel, person) = (*id, known.original, known.channel, known.person);
    if world.now > known.asked_at + SignedDuration::from_mins(15) {
        return Err(refuse(401, 50027, "Invalid Webhook Token"));
    }
    if !known.acknowledged {
        return Err(refuse(404, 10015, "Unknown Webhook"));
    }
    let is_waiting = |id: &u64| world.messages.get(id).is_some_and(|m| m.flags & LOADING != 0);
    let message = match rest {
        // The first one after "Dobby is thinking…" takes its place, and is as private as it was.
        [] if method == "POST" => match original.filter(is_waiting) {
            Some(waiting) => {
                rest::edit(world, waiting, body)?;
                waiting
            }
            None => {
                check_body(body)?;
                let is_private = body["flags"].as_u64().unwrap_or_default() & EPHEMERAL != 0;
                let private_to = is_private.then_some(person);
                let files = files::of_message(body, &[])?;
                world.post(Posted { private_to, files, ..rest::written(body, channel) })
            }
        },
        ["messages", which] => {
            let target = if *which == "@original" { original } else { which.parse().ok() };
            let target = target.filter(|target| {
                let answers = &world.interactions[&id].answers;
                world.messages.contains_key(target)
                    && (original == Some(*target) || answers.contains(target))
            });
            let target = target.ok_or(UNKNOWN_MESSAGE)?;
            match method {
                "GET" => return Ok(found(json::message(world, &world.messages[&target], false))),
                "PATCH" => {
                    rest::edit(world, target, body)?;
                }
                "DELETE" => {
                    if world.messages[&target].private_to.is_some() {
                        world.messages.remove(&target);
                    } else {
                        world.delete_messages(channel, &[target]);
                    }
                    return Ok((204, None));
                }
                _ => return Err(rest::no_route(world, method, rest)),
            }
            target
        }
        _ => return Err(rest::no_route(world, method, rest)),
    };
    world.interactions.get_mut(&id).unwrap().answered(message);
    Ok(found(json::message(world, &world.messages[&message], false)))
}

/// Uses a slash command. `options` is an object with the values by name; for a subcommand, the value
/// is the object of its own options.
pub fn command(world: &mut World, person: u64, channel: u64, name: &str, options: &Value) -> u64 {
    let is_dm = world.channel(channel).kind == DM;
    let named = |known: &&Value| known["name"] == name;
    let in_server = world.commands.iter().find(named).filter(|_| !is_dm);
    let anywhere = world.global_commands.iter().find(named).filter(|known| {
        let contexts = known["contexts"].as_array();
        contexts.is_none_or(|contexts| contexts.contains(&json!(u8::from(is_dm))))
    });
    let known = in_server.or(anywhere).cloned();
    let known = known.unwrap_or_else(|| panic!("Dobby has no command /{name} here"));
    let mut resolved = json!({});
    let options = chosen(world, &known, options, &mut resolved);
    let data = json!({
        "id": known["id"], "name": name, "type": 1, "options": options, "resolved": resolved,
    });
    ask(world, COMMAND, person, channel, data, None)
}

fn chosen(world: &World, known: &Value, given: &Value, resolved: &mut Value) -> Vec<Value> {
    let empty = Map::new();
    let given = given.as_object().unwrap_or(&empty);
    let options = known["options"].as_array().map_or(&[][..], Vec::as_slice);
    for name in given.keys() {
        let is_known = options.iter().any(|option| option["name"] == name.as_str());
        assert!(is_known, "{} has no option {name}", known["name"]);
    }
    let mut chosen = Vec::new();
    for option in options {
        let (name, kind) = (option["name"].as_str().unwrap(), option["type"].as_u64().unwrap());
        let Some(value) = given.get(name) else {
            assert!(option["required"] != true, "{} needs the option {name}", known["name"]);
            continue;
        };
        if matches!(kind, 1 | 2) {
            let inner = self::chosen(world, option, value, resolved);
            chosen.push(json!({"name": name, "type": kind, "options": inner}));
            continue;
        }
        if let Some(choices) = option["choices"].as_array().filter(|list| !list.is_empty()) {
            let is_offered = choices.iter().any(|choice| choice["value"] == *value);
            assert!(is_offered, "{name} does not offer {value}");
        }
        if matches!(kind, 6 | 7 | 8 | 11) {
            resolve(world, kind, value, resolved);
        }
        chosen.push(json!({"name": name, "type": kind, "value": value}));
    }
    chosen
}

/// Adds what an option's ID stands for.
fn resolve(world: &World, kind: u64, id: &Value, resolved: &mut Value) {
    let text = id.as_str().expect("an ID is a string");
    let id: u64 = text.parse().unwrap();
    let mut add = |list: &str, value: Value| resolved[list][text] = value;
    match kind {
        6 => {
            let person = world.person(id);
            add("users", json::user(person));
            if person.in_server {
                let mut member = json::partial_member(world, person);
                member["permissions"] = "0".into();
                add("members", member);
            }
        }
        7 => {
            let mut channel = json::channel(world, world.channel(id));
            channel["permissions"] = "0".into();
            add("channels", channel);
        }
        8 => add("roles", json::role(&world.roles[&id])),
        _ => add("attachments", json::attachment(world, &world.files[&id])),
    }
}

/// Presses the button with this label.
pub fn press(world: &mut World, person: u64, message: u64, label: &str) -> u64 {
    let known = world.messages.get(&message).expect("there is no such message");
    let sees = known.private_to.is_none_or(|only| only == person);
    let channel = known.channel;
    assert!(sees && world.can(person, channel, VIEW), "they can't see this message");
    let components = known.components.as_array().unwrap();
    let buttons = all_components(components).into_iter().filter(|part| part["type"] == 2);
    let button = buttons.clone().find(|button| button["label"] == label);
    let labels: Vec<_> = buttons.map(|button| button["label"].to_string()).collect();
    let button = button.unwrap_or_else(|| panic!("no button {label}, only {labels:?}"));
    assert!(button["disabled"] != true, "the button {label} is disabled");
    let id = button["custom_id"].as_str().expect("a link has no answer").to_owned();
    let data = json!({"custom_id": id, "component_type": 2, "values": []});
    ask(world, COMPONENT, person, channel, data, Some(message))
}

/// Sends the form that Dobby opened as an answer to `interaction`. `fields` has the values by
/// custom ID; a list is for uploads and choices.
pub fn fill_in(world: &mut World, interaction: u64, fields: &Value) -> u64 {
    let known = &world.interactions[&interaction];
    let (person, channel, source) = (known.person, known.channel, known.source);
    let form = known.form.clone().expect("Dobby opened no form");
    let mut left: Vec<_> = fields.as_object().unwrap().keys().cloned().collect();
    let mut resolved = json!({});
    let parts = form["components"].as_array().unwrap();
    let mut number = 0;
    let filled =
        parts.iter().map(|part| filled(world, part, fields, &mut left, &mut resolved, &mut number));
    let components: Vec<_> = filled.collect();
    assert!(left.is_empty(), "the form has no field {left:?}");
    let data = json!({
        "custom_id": form["custom_id"], "components": components, "resolved": resolved,
    });
    ask(world, FORM, person, channel, data, source)
}

fn filled(
    world: &World,
    part: &Value,
    fields: &Value,
    left: &mut Vec<String>,
    resolved: &mut Value,
    number: &mut u32,
) -> Value {
    *number += 1;
    let mut answer = json!({"type": part["type"], "id": *number});
    if let Some(inner) = part["components"].as_array() {
        let inner = inner.iter().map(|part| filled(world, part, fields, left, resolved, number));
        answer["components"] = inner.collect::<Vec<_>>().into();
    }
    if part["component"].is_object() {
        answer["component"] = filled(world, &part["component"], fields, left, resolved, number);
    }
    let Some(id) = part["custom_id"].as_str() else { return answer };
    answer["custom_id"] = id.into();
    left.retain(|name| name != id);
    let value = &fields[id];
    let length = value.as_str().map_or(0, |text| text.chars().count());
    // Fields are required unless they say otherwise.
    let is_missing = value.is_null() || value == "";
    assert!(!is_missing || part["required"] == false, "the form needs {id}");
    let limit = |name: &str| part[name].as_u64().and_then(|limit| usize::try_from(limit).ok());
    let fits = limit("max_length").is_none_or(|most| length <= most)
        && (is_missing || limit("min_length").is_none_or(|least| length >= least));
    assert!(fits, "{id} is too short or too long for the form");
    if part["type"] == 4 {
        answer["value"] = if value.is_null() { "".into() } else { value.clone() };
    } else {
        let values = value.as_array().cloned().unwrap_or_default();
        if part["type"] == 19 {
            values.iter().for_each(|file| resolve(world, 11, file, resolved));
        }
        answer["values"] = values.into();
    }
    answer
}

fn ask(
    world: &mut World,
    kind: u8,
    person: u64,
    channel: u64,
    data: Value,
    source: Option<u64>,
) -> u64 {
    let id = world.new_id();
    let token = format!("interaction-{id}");
    let known = world.person(person);
    let is_dm = world.channel(channel).kind == DM;
    assert!(world.can(person, channel, VIEW), "{} can't see this channel", known.name);
    let mut event = json!({
        "id": id.to_string(), "application_id": APPLICATION.to_string(), "type": kind,
        "token": token, "version": 1, "data": data, "channel_id": channel.to_string(),
        "channel": json::channel(world, world.channel(channel)), "locale": "en-US",
        "entitlements": [], "context": u8::from(is_dm), "attachment_size_limit": 10_485_760,
        "app_permissions": world.permissions(DOBBY, channel).to_string(),
        "authorizing_integration_owners": {"0": GUILD.to_string()},
    });
    if is_dm {
        event["user"] = json::user(known);
        event["authorizing_integration_owners"] = json!({"0": "0"});
    } else {
        event["member"] = json::member(world, known);
        event["member"]["permissions"] = world.permissions(person, channel).to_string().into();
        event["guild_id"] = GUILD.to_string().into();
        event["guild_locale"] = "en-US".into();
        event["guild"] = json!({"id": GUILD.to_string(), "locale": "en-US", "features": []});
    }
    let message = source.and_then(|source| world.messages.get(&source));
    if let Some(message) = message {
        event["message"] = json::message(world, message, false);
        event["message"]["attachments"] = json!([]);
    }
    let interaction = Interaction {
        token,
        kind,
        person,
        channel,
        asked: Instant::now(),
        asked_at: world.now,
        source,
        acknowledged: false,
        original: None,
        answers: Vec::new(),
        form: None,
    };
    world.interactions.insert(id, interaction);
    world.tell("INTERACTION_CREATE", 0, &event);
    id
}
