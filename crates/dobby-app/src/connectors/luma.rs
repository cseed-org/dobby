//! What the dashboard does not have: who comes to an event on Luma, and inviting people there.
//! Guests' names and addresses never go to the model.

use super::{actions::luma, answer, guests::Decide, is_email};
use crate::{
    App, Feature, HelpEntry,
    tool::{ApprovedCall, Effect, Proposal, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    access::AccessLevel,
    action::ApprovalRule,
    output::Message,
    ports::{connectors::Service, model::ToolDefinition},
};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde_json::{Value, json};

/// Events that ended longer ago are not looked for.
const LOOK_BACK: SignedDuration = SignedDuration::from_hours(24 * 30);
const PAGE: usize = 50;
const MAX_PAGES: usize = 20;
const MAX_INVITED: usize = 50;
/// Luma's limit.
const MAX_NOTE_CHARS: usize = 200;
pub const CONTEXT: &str = "working with Luma";
const STATUSES: &[(&str, &str)] = &[
    ("approved", "Going"),
    ("pending_approval", "Waiting for approval"),
    ("waitlist", "On the waitlist"),
    ("invited", "Invited, no answer yet"),
    ("declined", "Not going"),
];
/// Luma has more statuses, and may add some.
const OTHER: &str = "Other";

pub struct Luma;

impl Feature for Luma {
    fn name(&self) -> &'static str {
        "luma"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![HelpEntry {
            usage: "@Dobby, or a DM",
            description: "Ask who comes to an event on Luma, invite people, or approve or decline a guest",
            access: AccessLevel::Officer,
        }]
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let text = |description: &str| json!({"type": "string", "description": description});
        vec![
            ToolSpec {
                definition: ToolDefinition {
                    name: "list_luma_guests",
                    description: "Shows who registered for one of the club's events on Luma",
                    parameters: json!({
                        "type": "object",
                        "properties": {"event": text("Words from the event's title")},
                        "required": ["event"],
                        "additionalProperties": false,
                    }),
                },
                access: AccessLevel::Officer,
                effect: Effect::Read(Box::new(Guests)),
            },
            ToolSpec {
                definition: ToolDefinition {
                    name: "invite_on_luma",
                    description: "Drafts Luma's invitation to an event, by email",
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "event": text("The exact title of the event"),
                            "emails": {"type": "array", "items": {"type": "string"}},
                            "note": {
                                "type": ["string", "null"],
                                "description": "A short note in the invitation, if they want one",
                            },
                        },
                        "required": ["event", "emails", "note"],
                        "additionalProperties": false,
                    }),
                },
                access: AccessLevel::Officer,
                effect: Effect::Write(ApprovalRule::Requester, Box::new(Invite)),
            },
            ToolSpec {
                definition: ToolDefinition {
                    name: "decide_luma_guest",
                    description: "Drafts approving or declining one guest of an event on Luma",
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "event": text("The exact title of the event"),
                            "guest": text("The guest's whole name or email address"),
                            "decision": {"type": "string", "enum": ["approve", "decline"]},
                        },
                        "required": ["event", "guest", "decision"],
                        "additionalProperties": false,
                    }),
                },
                access: AccessLevel::Officer,
                effect: Effect::Write(ApprovalRule::Requester, Box::new(Decide)),
            },
        ]
    }
}

pub fn invalid(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, CONTEXT).told(told)
}

pub struct Event {
    pub id: String,
    pub name: String,
    starts: Option<Timestamp>,
}

impl Event {
    pub fn day(&self, zone: &TimeZone) -> String {
        self.starts.map_or_else(
            || "no date".to_owned(),
            |starts| starts.to_zoned_datetime(zone.clone()).strftime("%B %-d, %Y").to_string(),
        )
    }
}

/// Every entry of a list that comes in pages.
pub async fn all(app: &App, path: &'static str, mut arguments: Value) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    arguments["pagination_limit"] = json!(PAGE);
    for _ in 0..MAX_PAGES {
        let answer = app.call_service(Service::Luma, path, arguments.clone()).await?;
        let page = answer["entries"]
            .as_array()
            .ok_or(Error::new(ErrorKind::Unavailable, "reading a list from Luma"))?;
        entries.extend(page.iter().cloned());
        match answer["next_cursor"].as_str() {
            Some(cursor) if answer["has_more"] == true => {
                arguments["pagination_cursor"] = json!(cursor);
            }
            _ => return Ok(entries),
        }
    }
    // Rather nothing than a list that looks complete.
    Err(Error::new(ErrorKind::Unavailable, "reading a very long list from Luma")
        .told("That list is too long for Dobby. Open it on Luma."))
}

/// Events from the last month on whose title fits.
async fn events(app: &App, fits: impl Fn(&str) -> bool) -> Result<Vec<Event>> {
    let after = (app.now() - LOOK_BACK).to_string();
    let arguments = json!({"after": after, "sort_column": "start_at", "sort_direction": "asc"});
    let entries = all(app, luma::EVENTS, arguments).await?;
    let events = entries.iter().filter_map(|entry| {
        let name = entry["name"].as_str().filter(|name| fits(&name.trim().to_lowercase()))?;
        Some(Event {
            id: entry["id"].as_str().filter(|id| answer::is_id(id))?.to_owned(),
            name: name.to_owned(),
            starts: entry["start_at"].as_str().and_then(|time| time.parse().ok()),
        })
    });
    Ok(events.collect())
}

fn no_event() -> Error {
    Error::new(ErrorKind::NotFound, CONTEXT)
        .told("Dobby found no event with that title on Luma, from the last month on.")
}

/// The one event with exactly the title in `event`.
pub async fn one_event(app: &App, arguments: &Value) -> Result<Event> {
    let title = wanted(arguments)?;
    let mut found = events(app, |name| name == title).await?;
    if found.len() > 1 {
        return Err(invalid("Several events on Luma have that title. Do this on Luma."));
    }
    found.pop().ok_or_else(no_event)
}

/// What a guest's status means.
pub fn status(guest: &Value) -> &'static str {
    let status = guest["approval_status"].as_str();
    let known = STATUSES.iter().find(|(name, _)| status == Some(*name));
    known.map_or(OTHER, |(_, meaning)| *meaning)
}

fn wanted(arguments: &Value) -> Result<String> {
    let title = arguments["event"].as_str().unwrap_or_default().trim().to_lowercase();
    if title.is_empty() { Err(invalid("Say which event.")) } else { Ok(title) }
}

struct Guests;

#[async_trait]
impl ReadTool for Guests {
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput> {
        let words = wanted(&call.arguments.0)?;
        let zone = app.time_zone().await?;
        let mut found = events(app, |name| name.contains(&words)).await?;
        if found.len() > 1 {
            let mut message = Message::new("Which one? Ask again with the whole title:");
            for event in &found {
                message = message.then(format!("\n- {} ({})", event.name, event.day(&zone)));
            }
            // The whole title can be part of another one.
            found.retain(|event| event.name.trim().to_lowercase() == words);
            if found.len() != 1 {
                return Ok(message.into());
            }
        }
        let event = found.pop().ok_or_else(no_event)?;
        let guests = all(app, luma::GUESTS, json!({"event_id": event.id})).await?;
        let mut message = Message::new(format!("{} ({})", event.name, event.day(&zone)));
        for shown in STATUSES.iter().map(|(_, heading)| *heading).chain([OTHER]) {
            let names: Vec<&str> = guests
                .iter()
                .filter(|guest| status(guest) == shown)
                .map(|guest| guest["user_name"].as_str().unwrap_or("(no name)"))
                .collect();
            if !names.is_empty() {
                let count = names.len();
                let names = names.join(", ").replace(['\n', '\r'], " ");
                message = message.then(format!("\n{shown} ({count}): {names}"));
            }
        }
        if guests.is_empty() {
            message = message.then("\nNobody has registered yet.");
        }
        Ok(message.into())
    }
}

struct Invite;

#[async_trait]
impl WriteTool for Invite {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let arguments = &call.arguments.0;
        let zone = app.time_zone().await?;
        let emails = arguments["emails"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut people: Vec<String> = Vec::new();
        for email in emails {
            let email = email.as_str().map(str::trim).filter(|email| is_email(email));
            let email = email.ok_or(invalid("One of those is not an email address."))?;
            if !people.iter().any(|known| known.eq_ignore_ascii_case(email)) {
                people.push(email.to_owned());
            }
        }
        if people.is_empty() || people.len() > MAX_INVITED {
            return Err(invalid("Give between 1 and 50 email addresses."));
        }
        let note = arguments["note"].as_str().unwrap_or_default().trim();
        if note.chars().count() > MAX_NOTE_CHARS {
            return Err(invalid("Luma allows 200 characters in the note. Shorten it."));
        }
        let event = one_event(app, arguments).await?;
        let question = format!("Send Luma's invitation for this event on {}?", event.day(&zone));
        let mut card = Message::new(question)
            .exact(&event.name)
            .then(format!("To {}:", people.len()))
            .exact(&people.join("\n"));
        if !note.is_empty() {
            card = card.then("With this note:").exact(note);
        }
        let parameters = json!({"event": event.id, "emails": people, "note": note});
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        let event = parameters["event"].as_str();
        Ok(format!("luma:{}", event.ok_or(Error::new(ErrorKind::InvalidInput, CONTEXT))?))
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let emails = parameters["emails"].as_array().map(Vec::as_slice).unwrap_or_default();
        let guests: Vec<Value> = emails.iter().map(|email| json!({"email": email})).collect();
        let mut arguments = json!({"event_id": parameters["event"], "guests": guests});
        if let Some(note) = parameters["note"].as_str().filter(|note| !note.is_empty()) {
            arguments["message"] = json!(note);
        }
        let answer = app.call_service(Service::Luma, luma::INVITE, arguments).await?;
        let skipped: Vec<&str> = answer["skipped"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|guest| guest["email"].as_str())
            .collect();
        let message = Message::new("Luma is sending the invitations.");
        Ok(if skipped.is_empty() {
            message.into()
        } else {
            let why = " It leaves these out, because they unsubscribed or were removed:";
            message.then(why).exact(&skipped.join("\n")).into()
        })
    }
}
