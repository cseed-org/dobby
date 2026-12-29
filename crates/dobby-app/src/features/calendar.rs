//! The club's calendar on the dashboard: `/events`, changes, each on a card first, and `/email`.

mod address;
mod agenda;
mod guests;

use crate::{
    App, Feature, HelpEntry,
    command::CommandSpec,
    dashboard::status::MEETING_GUESTS,
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    access::AccessLevel,
    action::ApprovalRule,
    ids::UserId,
    output::{Message, Visibility},
    ports::{
        dashboard::{Field, Meeting, MeetingChange, Moment, NewMeeting, Reader, Revision},
        model::ToolDefinition,
    },
};
use jiff::{
    SignedDuration, Timestamp, ToSpan as _,
    civil::{Date, DateTime},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fmt::Write as _;

const PREPARING: &str = "preparing a calendar change";
const USUAL_LENGTH: SignedDuration = SignedDuration::from_hours(1);
/// How far ahead a meeting is looked for when nobody says its day.
const DAYS_AHEAD: i32 = 180;
/// The dashboard's limits.
const MAX_TITLE: usize = 200;
const MAX_PLACE: usize = 500;
const MAX_TEXT: usize = 10_000;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Calendar)]
}

struct Calendar;

impl Feature for Calendar {
    fn name(&self) -> &'static str {
        "calendar"
    }

    fn help(&self) -> Vec<HelpEntry> {
        let entry =
            |usage, description| HelpEntry { usage, description, access: AccessLevel::Officer };
        vec![
            entry(
                "/events [when] [until] [except]",
                "What is on the club calendar: meetings, events and programs",
            ),
            entry(
                "/email [address] [reset]",
                "Where your own meeting invitations go: see it, choose another address, or go back \
                 to your account's",
            ),
            entry(
                "@Dobby, or a DM",
                "Create, change or delete a meeting and its guests, after you confirm it",
            ),
        ]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        let (access, reply) = (AccessLevel::Officer, Visibility::Private);
        vec![
            CommandSpec::new::<agenda::EventsCommand>(access, reply, agenda::Agenda),
            CommandSpec::new::<address::EmailCommand>(access, reply, address::Email),
        ]
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let tool = |definition, handler| ToolSpec {
            definition,
            access: AccessLevel::Officer,
            effect: Effect::Write(ApprovalRule::Requester, handler),
        };
        vec![
            tool(create_definition(), Box::new(Create)),
            tool(change_definition(), Box::new(Change)),
            tool(delete_definition(), Box::new(Delete)),
            tool(address::definition(), Box::new(address::SetAddress)),
            agenda::tool(),
        ]
    }
}

const START: &str = "Local time of the club, such as 2027-01-12T18:00. Never with an offset.";

fn create_definition() -> ToolDefinition {
    ToolDefinition {
        name: "create_meeting",
        description: "Proposes a new meeting on the club calendar. The person confirms it on a card. \
                      Only single meetings with a start time. Ask if the day or time is unclear. \
                      Give null for what the person didn't say.",
        parameters: json!({
            "type": "object",
            "properties": {
                "title": {"type": "string"},
                "start": {"type": "string", "description": START},
                "end": {
                    "type": ["string", "null"],
                    "description": "As start. One hour later if null."
                },
                "location": {"type": ["string", "null"]},
                "description": {"type": ["string", "null"]},
                "guests": {
                    "type": ["array", "null"],
                    "items": {"type": "string"},
                    "description": "Whom to invite, exactly as the person said it: a first or full name, an \
                                    @mention, or a team. Never add anyone, and never emails."
                },
                "email_guests": {
                    "type": ["boolean", "null"],
                    "description": "Whether guests get an invitation by email. Yes if null."
                },
                "calendar": {
                    "anyOf": [
                        {"type": "string", "enum": ["internal", "external"]},
                        {"type": "null"}
                    ],
                    "description": "Internal if null."
                }
            },
            "required": [
                "title", "start", "end", "location", "description", "guests", "email_guests",
                "calendar"
            ],
            "additionalProperties": false
        }),
    }
}

fn change_definition() -> ToolDefinition {
    let guests = |whom: &str| {
        json!({
            "type": ["array", "null"],
            "items": {"type": "string"},
            "description": format!("{whom}, exactly as the person said it: a first or full name, an \
                                    @mention, or a team. Never emails.")
        })
    };
    ToolDefinition {
        name: "change_meeting",
        description: "Proposes a change to one meeting on the club calendar. The person confirms it \
                      on a card. Give null for what stays as it is.",
        parameters: json!({
            "type": "object",
            "properties": {
                "meeting": {"type": "string", "description": "Its title now."},
                "day": {
                    "type": ["string", "null"],
                    "description": "The day it is on now, such as 2027-01-12. Null if nobody said it."
                },
                "title": {"type": ["string", "null"], "description": "The new title."},
                "start": {"type": ["string", "null"], "description": START},
                "end": {
                    "type": ["string", "null"],
                    "description": "As start. It keeps its length if null."
                },
                "location": {
                    "type": ["string", "null"],
                    "description": "The new one. Empty only to remove it."
                },
                "description": {
                    "type": ["string", "null"],
                    "description": "The new one. Empty only to remove it."
                },
                "add_guests": guests("Whom to invite as well"),
                "remove_guests": guests("Whom to take off the guest list"),
                "email_guests": {
                    "type": ["boolean", "null"],
                    "description": "Whether all guests get an email about it. Only what the person said, \
                                    never your own choice. Null if they said nothing about emails."
                }
            },
            "required": [
                "meeting", "day", "title", "start", "end", "location", "description", "add_guests",
                "remove_guests", "email_guests"
            ],
            "additionalProperties": false
        }),
    }
}

fn delete_definition() -> ToolDefinition {
    ToolDefinition {
        name: "delete_meeting",
        description: "Proposes to delete one meeting from the club calendar. The person confirms it \
                      on a card.",
        parameters: json!({
            "type": "object",
            "properties": {
                "meeting": {"type": "string", "description": "Its title."},
                "day": {
                    "type": ["string", "null"],
                    "description": "The day it is on, such as 2027-01-12. Null if nobody said it."
                }
            },
            "required": ["meeting", "day"],
            "additionalProperties": false
        }),
    }
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|error| Error::new(ErrorKind::InvalidInput, PREPARING).caused_by(error))
}

fn to_value(value: &impl Serialize) -> Result<Hidden<Value>> {
    let value = serde_json::to_value(value);
    value.map(Hidden).map_err(|error| Error::internal(PREPARING).caused_by(error))
}

fn refuse(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, PREPARING).told(told)
}

/// A local time that is there exactly once.
fn at(local: DateTime, zone: &TimeZone) -> Result<Timestamp> {
    zone.to_ambiguous_timestamp(local).unambiguous().map_err(|error| {
        refuse("The clocks change at that time, so it isn't clear. Choose another one.")
            .caused_by(error)
    })
}

/// "Tue, Jan 12, 2027, 6:00 PM to 7:00 PM (UTC-08:00)".
fn when(start: Timestamp, end: Timestamp, zone: &TimeZone) -> String {
    let (start, end) = (start.to_zoned_datetime(zone.clone()), end.to_zoned_datetime(zone.clone()));
    let end_format =
        if start.date() == end.date() { "%-I:%M %p" } else { "%a, %b %-d, %Y, %-I:%M %p" };
    format!(
        "{} to {} (UTC{})",
        start.strftime("%a, %b %-d, %Y, %-I:%M %p"),
        end.strftime(end_format),
        start.strftime("%:z")
    )
}

fn check_text(text: &str, most: usize) -> Result<()> {
    // The dashboard counts as JavaScript does.
    if text.encode_utf16().count() > most {
        return Err(refuse("That text is too long for the calendar. Make it shorter."));
    }
    Ok(())
}

fn check_title(title: &str) -> Result<()> {
    if title.trim().is_empty() {
        return Err(refuse("The meeting needs a title."));
    }
    check_text(title, MAX_TITLE)
}

fn check_times(start: Timestamp, end: Timestamp, app: &App) -> Result<()> {
    if end <= start {
        return Err(refuse("The meeting has to end after it starts."));
    }
    if start < app.now() {
        return Err(refuse("That time is over already. Choose a later one."));
    }
    Ok(())
}

const fn yes_or_no(yes: bool) -> &'static str {
    if yes { "yes" } else { "no" }
}

struct Create;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArguments {
    title: String,
    start: DateTime,
    end: Option<DateTime>,
    location: Option<String>,
    description: Option<String>,
    guests: Option<Vec<String>>,
    email_guests: Option<bool>,
    calendar: Option<CalendarName>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CalendarName {
    Internal,
    External,
}

#[async_trait]
impl WriteTool for Create {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let wanted: CreateArguments = parse(call.arguments.0)?;
        let zone = app.time_zone().await?;
        check_title(&wanted.title)?;
        check_text(wanted.location.as_deref().unwrap_or_default(), MAX_PLACE)?;
        check_text(wanted.description.as_deref().unwrap_or_default(), MAX_TEXT)?;
        let start = at(wanted.start, &zone)?;
        let end = wanted.end.map_or(Ok(start + USUAL_LENGTH), |end| at(end, &zone))?;
        check_times(start, end, app)?;
        let wanted_guests = wanted.guests.unwrap_or_default();
        let (invitees, names) = if wanted_guests.is_empty() {
            (vec![], vec![])
        } else {
            guests::find(&wanted_guests, &app.services.dashboard.officers().await?)?
        };
        let send_invites = !invitees.is_empty() && wanted.email_guests.unwrap_or(true);
        let calendar = wanted.calendar.unwrap_or(CalendarName::Internal);
        let filled = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
        let meeting = NewMeeting {
            calendar_key: match calendar {
                CalendarName::Internal => "internal".into(),
                CalendarName::External => "external".into(),
            },
            title: wanted.title.trim().to_owned(),
            description: filled(wanted.description),
            location: filled(wanted.location),
            starts_at: Some(Moment::At(start)),
            ends_at: Some(Moment::At(end)),
            tentative_from: None,
            tentative_to: None,
            invitees,
            send_invites,
        };
        let mut text = format!(
            "Title: {}\nWhen: {}\nCalendar: {}",
            meeting.title,
            when(start, end, &zone),
            meeting.calendar_key
        );
        if let Some(location) = &meeting.location {
            let _ = write!(text, "\nLocation: {location}");
        }
        if !names.is_empty() {
            let _ = write!(text, "\nGuests: {}", names.join(", "));
            let _ = write!(text, "\nGuests get an email: {}", yes_or_no(send_invites));
        }
        if let Some(description) = &meeting.description {
            let _ = write!(text, "\nDescription: {description}");
        }
        let card = Message::new("**New meeting.** I'd put this on the calendar:").exact(&text);
        Ok(Proposal { parameters: to_value(&meeting)?, card })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("meeting:new".into())
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let meeting: NewMeeting = parse(call.parameters.0.clone())?;
        let made = app.services.dashboard.create_meeting(call.for_dashboard(), &meeting).await?;
        let message = Message::new("Dobby has created the meeting! Happy to help, Dobby is.");
        Ok(ToolOutput { message, for_model: None, external_id: Some(made.id) })
    }
}

/// The one meeting with this title. Never a guess.
async fn find(
    app: &App,
    person: UserId,
    title: &str,
    day: Option<Date>,
    zone: &TimeZone,
) -> Result<(Meeting, Timestamp, Option<Timestamp>)> {
    let today = app.now().to_zoned_datetime(zone.clone()).date();
    let from = day.unwrap_or(today);
    let length = if day.is_some() { 1 } else { DAYS_AHEAD };
    let out_of_range = |error| Error::new(ErrorKind::InvalidInput, PREPARING).caused_by(error);
    let to = from.checked_add(length.days()).map_err(out_of_range)?;
    let reader = Reader::Officer(person);
    let mut meetings = app.services.dashboard.calendar(reader, from, to).await?;
    let title = title.trim().to_lowercase();
    let name = |meeting: &Meeting| meeting.title.expose().to_lowercase();
    if meetings.iter().any(|meeting| name(meeting) == title) {
        meetings.retain(|meeting| name(meeting) == title);
    } else {
        meetings.retain(|meeting| !title.is_empty() && name(meeting).contains(&title));
    }
    // Events and programs are on the calendar too, but only the dashboard can change them.
    let is_meeting = |meeting: &Meeting| !matches!(&*meeting.source_kind, "event" | "program");
    if meetings.iter().any(is_meeting) {
        meetings.retain(is_meeting);
    }
    let mut meetings = meetings.into_iter();
    let (meeting, other) = (meetings.next(), meetings.next());
    let meeting = meeting.ok_or_else(|| {
        Error::new(ErrorKind::NotFound, PREPARING)
            .told("Dobby found no such meeting on the calendar. Say its title and day.")
    })?;
    if other.is_some() {
        return Err(refuse("More than one meeting fits. Say its whole title and its day."));
    }
    let Some(Moment::At(start)) = meeting.starts_at.filter(|_| meeting.editable) else {
        return Err(refuse(
            "Dobby can only change single meetings that have a time and were made in the \
             dashboard's calendar. Change this one on the dashboard.",
        ));
    };
    let end = match meeting.ends_at {
        Some(Moment::At(end)) => Some(end),
        _ => None,
    };
    Ok((meeting, start, end))
}

/// Which meeting, as the person saw it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    id: String,
    seen: Revision,
    #[serde(default)]
    change: MeetingChange,
}

fn target(parameters: &Value) -> Result<String> {
    Ok(format!("meeting:{}", parse::<Seen>(parameters.clone())?.id))
}

fn changed_meanwhile(error: Error) -> Error {
    if error.kind() == ErrorKind::Conflict {
        return error.told(
            "Someone changed that meeting since you asked, or a guest answered. Dobby left it as it \
             is. Ask again.",
        );
    }
    error
}

struct Change;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeArguments {
    meeting: String,
    day: Option<Date>,
    title: Option<String>,
    start: Option<DateTime>,
    end: Option<DateTime>,
    location: Option<String>,
    description: Option<String>,
    add_guests: Option<Vec<String>>,
    remove_guests: Option<Vec<String>>,
    email_guests: Option<bool>,
}

#[async_trait]
impl WriteTool for Change {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let wanted: ChangeArguments = parse(call.arguments.0)?;
        let zone = app.time_zone().await?;
        let (meeting, start, end) =
            find(app, call.caller.user, &wanted.meeting, wanted.day, &zone).await?;
        let old_end = end.unwrap_or(start + USUAL_LENGTH);
        let mut change = MeetingChange::default();
        let mut text =
            format!("Meeting: {}\nWhen: {}", meeting.title.expose(), when(start, old_end, &zone));
        if let Some(title) = wanted.title.filter(|title| title.trim() != meeting.title.expose()) {
            check_title(&title)?;
            let _ = write!(text, "\nNew title: {}", title.trim());
            change.title = Some(title.trim().to_owned());
        }
        if wanted.start.is_some() || wanted.end.is_some() {
            let new_start = wanted.start.map_or(Ok(start), |local| at(local, &zone))?;
            let new_end = match wanted.end {
                Some(local) => at(local, &zone)?,
                None => new_start + old_end.duration_since(start),
            };
            check_times(new_start, new_end, app)?;
            if (new_start, Some(new_end)) != (start, end) {
                let _ = write!(text, "\nNew time: {}", when(new_start, new_end, &zone));
                change.starts_at = Field::To(Moment::At(new_start));
                change.ends_at = Field::To(Moment::At(new_end));
            }
        }
        if let Some(location) = wanted.location.filter(|it| it.trim() != meeting.location.expose())
        {
            check_text(&location, MAX_PLACE)?;
            let or_none = |text: &str| if text.is_empty() { "none" } else { text }.to_owned();
            let (old, new) = (or_none(meeting.location.expose()), or_none(location.trim()));
            let _ = write!(text, "\nLocation now: {old}\nNew location: {new}");
            change.location = Some(location.trim().to_owned());
        }
        if let Some(description) = wanted.description {
            check_text(&description, MAX_TEXT)?;
            if description.trim().is_empty() {
                text.push_str("\nDescription: will be removed");
                change.description = Some(String::new());
            } else {
                let _ = write!(text, "\nNew description, in place of any there is: {description}");
                change.description = Some(description);
            }
        }
        let add = wanted.add_guests.unwrap_or_default();
        let remove = wanted.remove_guests.unwrap_or_default();
        let is_about_guests = !add.is_empty() || !remove.is_empty();
        if is_about_guests {
            app.need_from_dashboard(MEETING_GUESTS).await?;
        }
        let emails = wanted.email_guests.unwrap_or(meeting.send_invites);
        if change == MeetingChange::default() && emails == meeting.send_invites && !is_about_guests
        {
            return Err(refuse("That changes nothing: the meeting is like that already."));
        }
        if emails || meeting.send_invites || is_about_guests {
            let officers = app.services.dashboard.officers().await?;
            let (guests, mail) = guests::change(&add, &remove, &officers, &meeting)?;
            // One officer more or less can email everyone, so nobody decides that but the person.
            if is_about_guests && wanted.email_guests.is_none() {
                return Err(mail.question());
            }
            text.push_str(&guests.lines());
            let only_description =
                MeetingChange { description: change.description.clone(), ..Default::default() };
            // The dashboard emails guests about every other change that Dobby can make.
            let is_no_news = !is_about_guests && change == only_description;
            let mail = match (emails, meeting.send_invites) {
                (true, true) if is_no_news => {
                    "Guests get no email about a new description alone.".into()
                }
                (true, false) if is_no_news => mail.turned_on(),
                _ => mail.with(emails),
            };
            let _ = write!(text, "\nEmails: {mail}");
            (change.add_invitees, change.remove_invitees) = guests.invitees();
            change.send_invites = Some(emails);
        }
        let card = Message::new("**Change a meeting.** I'd do this:").exact(&text);
        let parameters = Seen { id: meeting.id, seen: meeting.updated_at, change };
        Ok(Proposal { parameters: to_value(&parameters)?, card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let Seen { id, seen, change } = parse(call.parameters.0.clone())?;
        let dashboard = &app.services.dashboard;
        let changed = dashboard.change_meeting(call.for_dashboard(), &id, &seen, &change).await;
        changed.map_err(changed_meanwhile)?;
        let message =
            Message::new("Dobby has changed the meeting! Always happy to help, Dobby is.");
        Ok(ToolOutput { message, for_model: None, external_id: Some(id) })
    }
}

struct Delete;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteArguments {
    meeting: String,
    day: Option<Date>,
}

#[async_trait]
impl WriteTool for Delete {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let wanted: DeleteArguments = parse(call.arguments.0)?;
        let zone = app.time_zone().await?;
        let (meeting, start, end) =
            find(app, call.caller.user, &wanted.meeting, wanted.day, &zone).await?;
        let mut text = format!(
            "Meeting: {}\nWhen: {}",
            meeting.title.expose(),
            when(start, end.unwrap_or(start + USUAL_LENGTH), &zone)
        );
        if !meeting.location.expose().is_empty() {
            let _ = write!(text, "\nLocation: {}", meeting.location.expose());
        }
        let officers = app.services.dashboard.officers().await?;
        let (_, mail) = guests::change(&[], &[], &officers, &meeting)?;
        let _ = write!(text, "\nEmails: {}", mail.with(meeting.send_invites));
        let card = Message::new("**Delete a meeting.** I'd delete this one:").exact(&text);
        let change = MeetingChange::default();
        let parameters = Seen { id: meeting.id, seen: meeting.updated_at, change };
        Ok(Proposal { parameters: to_value(&parameters)?, card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        target(parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let Seen { id, seen, .. } = parse(call.parameters.0.clone())?;
        let deleted = app.services.dashboard.delete_meeting(call.for_dashboard(), &id, &seen).await;
        deleted.map_err(changed_meanwhile)?;
        let message = Message::new("Dobby has deleted the meeting. It is gone from the calendar.");
        Ok(ToolOutput { message, for_model: None, external_id: Some(id) })
    }
}
