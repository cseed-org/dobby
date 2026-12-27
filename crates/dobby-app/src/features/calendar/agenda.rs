//! What is on the club's calendar: `/events`, and the same for chat.
//!
//! The dashboard's calendar has the club's events and programs in it, next to the meetings, so nothing
//! else is read. Officers see drafts there too, so the answer goes to the asker alone.

use crate::{
    App,
    command::{CommandCall, CommandHandler},
    features::tasks::{
        read_date,
        text::{date, one_line, plain},
    },
    tool::{Effect, ReadTool, ToolCall, ToolOutput, ToolSpec},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    ids::UserId,
    output::Message,
    ports::{
        dashboard::{Meeting, MeetingKind, Moment, Reader},
        model::ToolDefinition,
    },
};
use jiff::{Timestamp, ToSpan as _, civil::Date, tz::TimeZone};
use serde::Deserialize;
use serde_json::json;
use std::fmt::Write as _;
use twilight_interactions::command::{CommandModel, CreateCommand};

const READING: &str = "reading the calendar";
/// Shown when nobody says until when.
const USUAL_DAYS: i32 = 7;
/// The same, when they look for a title.
const SEARCH_DAYS: i32 = 180;
/// The dashboard's limit.
const MAX_DAYS: i32 = 366;
const MAX_LISTED: usize = 40;
/// How the dashboard marks an event that isn't published.
const DRAFT: &str = "[Draft] ";

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "events",
    desc = "See what is on the club calendar: meetings, events and programs"
)]
pub(super) struct EventsCommand {
    /// A day or a period: today, Friday, Jan 15, this week, next month. The next 7 days if empty
    when: Option<String>,
    /// The last day, such as Jan 20
    until: Option<String>,
    /// Leave out what has this in its title. Commas between several
    except: Option<String>,
}

pub(super) struct Agenda;

/// Which part of the calendar. The last day counts.
struct Wanted {
    from: Date,
    to: Date,
    title: Option<String>,
    except: Vec<String>,
}

fn refuse(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, READING).told(told)
}

#[async_trait]
impl CommandHandler for Agenda {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let person = call.caller.user;
        let EventsCommand { when, until, except } = call.options()?;
        let today = app.now().to_zoned_datetime(app.time_zone().await?).date();
        let (from, to) = period(when.as_deref(), until.as_deref(), today)?;
        let except = except.iter().flat_map(|all| all.split(',')).map(str::to_owned).collect();
        show(app, person, Wanted { from, to, title: None, except }).await
    }
}

pub(super) fn tool() -> ToolSpec {
    ToolSpec {
        definition: ToolDefinition {
            name: "list_meetings",
            description: "Shows what is on the club calendar on one or more days: meetings, events \
                          and programs together. Also for when something is, and for what is on \
                          except something. A week is Monday to Sunday. Give null for what the \
                          person didn't say.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "from": {
                        "type": ["string", "null"],
                        "description": "The first day, such as 2027-01-12. Today if null."
                    },
                    "to": {
                        "type": ["string", "null"],
                        "description": "The last day, which counts. If null: only the first day, or \
                                        7 days, or half a year for a title, if that is null too."
                    },
                    "title": {
                        "type": ["string", "null"],
                        "description": "Only what has these words in its title."
                    },
                    "except": {
                        "type": ["array", "null"],
                        "items": {"type": "string"},
                        "description": "Titles to leave out, as the person said them."
                    }
                },
                "required": ["from", "to", "title", "except"],
                "additionalProperties": false
            }),
        },
        access: AccessLevel::Officer,
        effect: Effect::Read(Box::new(Agenda)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    from: Option<Date>,
    to: Option<Date>,
    title: Option<String>,
    except: Option<Vec<String>>,
}

#[async_trait]
impl ReadTool for Agenda {
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput> {
        let Arguments { from, to, title, except } = serde_json::from_value(call.arguments.0)
            .map_err(|error| Error::new(ErrorKind::InvalidInput, READING).caused_by(error))?;
        let today = app.now().to_zoned_datetime(app.time_zone().await?).date();
        let to = match (from, to) {
            (_, Some(to)) => to,
            (Some(from), None) => from,
            (None, None) if title.is_some() => days_after(today, SEARCH_DAYS),
            (None, None) => days_after(today, USUAL_DAYS - 1),
        };
        let from = from.unwrap_or(today);
        let wanted = Wanted { from, to, title, except: except.unwrap_or_default() };
        Ok(show(app, call.caller.user, wanted).await?.into())
    }
}

fn days_after(day: Date, days: i32) -> Date {
    day.saturating_add(days.days())
}

/// The first and the last day that someone typed.
fn period(when: Option<&str>, until: Option<&str>, today: Date) -> Result<(Date, Date)> {
    let unclear = || {
        refuse(
            "Dobby couldn't read that date. Write it like Friday, Jan 15, 2027-01-15, this week or \
             next month.",
        )
    };
    let small = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let when = when.map(small).filter(|when| !when.is_empty());
    let until = until.map(small).filter(|until| !until.is_empty());
    let sunday = days_after(today, 7 - i32::from(today.weekday().to_monday_one_offset()));
    let next_month = days_after(today.last_of_month(), 1);
    let (from, to) = match when.as_deref() {
        None => (today, days_after(today, USUAL_DAYS - 1)),
        Some("week" | "this week") => (today, sunday),
        Some("next week") => (days_after(sunday, 1), days_after(sunday, 7)),
        Some("month" | "this month") => (today, today.last_of_month()),
        Some("next month") => (next_month, next_month.last_of_month()),
        Some(day) => {
            let day = read_date(day.trim_start_matches("this "), today).ok_or_else(unclear)?;
            (day, day)
        }
    };
    match until {
        // From that day on: after "Dec 30", "Jan 2" is in the next year.
        Some(until) => Ok((from, read_date(&until, from).ok_or_else(unclear)?)),
        None => Ok((from, to)),
    }
}

async fn show(app: &App, person: UserId, wanted: Wanted) -> Result<Message> {
    let Wanted { from, to, .. } = wanted;
    if to < from {
        return Err(refuse("The last day is before the first one."));
    }
    let end = days_after(to, 1);
    if end > days_after(from, MAX_DAYS) {
        return Err(refuse("That is more than a year. Ask for fewer days."));
    }
    let zone = app.time_zone().await?;
    let today = app.now().to_zoned_datetime(zone.clone()).date();
    let mut items = app.services.dashboard.calendar(Reader::Officer(person), from, end).await?;
    let words = wanted.title.as_deref().map(searched).filter(|words| !words.is_empty());
    if let Some(words) = &words {
        items.retain(|item| simple(title(item)).contains(words));
    }
    let (mut left_out, mut seen) = (String::new(), vec![]);
    for except in &wanted.except {
        let (words, before) = (searched(except), items.len());
        if words.is_empty() || seen.contains(&words) {
            continue;
        }
        items.retain(|item| !simple(title(item)).contains(&words));
        // Said, so that nobody takes a part for the whole.
        let count = match before - items.len() {
            0 => "nothing".into(),
            count => count.to_string(),
        };
        let _ = write!(left_out, "\nLeft out for “{}”: {count}.", shown(except, 80));
        seen.push(words);
    }

    let day = |day| date(day, today);
    let mut days = day(from);
    if to != from {
        let _ = write!(days, " to {}", day(to));
    }
    let what = words.map(|_| shown(wanted.title.as_deref().unwrap_or_default(), 80));
    let what = what.map(|title| format!(" with “{title}”")).unwrap_or_default();
    if items.is_empty() {
        return Ok(Message::new(format!("Nothing{what} is on the calendar, {days}.{left_out}")));
    }
    // What began earlier and still goes on is on the first day.
    let on = |item: &Meeting| {
        let start = item.starts_at.map(|start| start.date(&zone)).or(item.tentative_from);
        start.unwrap_or(from).max(from)
    };
    // Whole days first.
    items.sort_by_key(|item| {
        let time = match item.starts_at {
            Some(Moment::At(time)) => Some(time),
            _ => None,
        };
        (on(item), time)
    });
    let mut text = format!("**On the calendar{what}: {days}**");
    let mut last = None;
    for item in items.iter().take(MAX_LISTED) {
        let on = on(item);
        if last != Some(on) {
            let _ = write!(text, "\n**{}**", day(on));
            last = Some(on);
        }
        text.push_str(&line(item, on, &zone));
    }
    if items.len() > MAX_LISTED {
        let _ = write!(text, "\n…and {} more. Ask for fewer days.", items.len() - MAX_LISTED);
    }
    Ok(Message::new(text + &left_out))
}

fn simple(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// What a title has to have in it: "the officer meeting" is called "Officer meeting".
fn searched(text: &str) -> String {
    let text = simple(text);
    text.strip_prefix("the ").map(str::to_owned).unwrap_or(text)
}

fn shown(text: &str, most: usize) -> String {
    plain(&one_line(text, most))
}

fn title(item: &Meeting) -> &str {
    let title = item.title.expose();
    if item.source_kind == "event" { title.strip_prefix(DRAFT).unwrap_or(title) } else { title }
}

/// `- 6:00 PM to 7:00 PM · **Planning** · Room 9`, under the day it is listed on.
fn line(item: &Meeting, day: Date, zone: &TimeZone) -> String {
    let mut line = format!("\n- {} · **{}**", when(item, day, zone), shown(title(item), 200));
    let is_event = item.source_kind == "event";
    if is_event && item.title.expose().starts_with(DRAFT) {
        line.push_str(" (draft)");
    }
    let place = item.location.expose();
    if !place.trim().is_empty() {
        let _ = write!(line, " · {}", shown(place, 80));
    }
    line.push_str(match (&*item.source_kind, item.kind, item.done) {
        ("event", ..) => " · event",
        ("program", ..) => " · program",
        (_, MeetingKind::Deadline, true) => " · deadline, done",
        (_, MeetingKind::Deadline, false) => " · deadline",
        _ => "",
    });
    line
}

/// In the club's time, as the day above it.
fn when(item: &Meeting, day: Date, zone: &TimeZone) -> String {
    let short = |date: Date| date.strftime("%a, %b %-d").to_string();
    let days = |first: Date, last: Date| match last > first {
        true => format!(" {} to {}", short(first), short(last)),
        false => String::new(),
    };
    let time = |at: Timestamp| {
        let at = at.to_zoned_datetime(zone.clone());
        let format = if at.date() == day { "%-I:%M %p" } else { "%a, %b %-d, %-I:%M %p" };
        at.strftime(format).to_string()
    };
    match (item.starts_at, item.ends_at) {
        (Some(Moment::At(start)), Some(Moment::At(end))) => {
            format!("{} to {}", time(start), time(end))
        }
        (Some(Moment::At(start)), _) => time(start),
        (Some(Moment::On(first)), end) => {
            // The dashboard gives the day after the last one.
            let end = end.map_or(first, |end| end.date(zone).saturating_sub(1.days()));
            format!("all day{}", days(first, end))
        }
        (None, _) => match (item.tentative_from, item.tentative_to) {
            (Some(first), Some(last)) => format!("maybe{}", days(first, last)),
            _ => "maybe".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_period_is_read_or_refused_but_never_guessed() {
        // A Saturday.
        let today: Date = "2026-12-26".parse().unwrap();
        for (when, until, days) in [
            (None, None, "2026-12-26 2027-01-01"),
            (Some(" "), Some(""), "2026-12-26 2027-01-01"),
            (Some("today"), None, "2026-12-26 2026-12-26"),
            (Some("This  Friday"), None, "2027-01-01 2027-01-01"),
            (Some("this week"), None, "2026-12-26 2026-12-27"),
            (Some("next week"), None, "2026-12-28 2027-01-03"),
            (Some("this month"), None, "2026-12-26 2026-12-31"),
            (Some("Next month"), None, "2027-01-01 2027-01-31"),
            (Some("Dec 30"), Some("Jan 2"), "2026-12-30 2027-01-02"),
            (None, Some("jan 15"), "2026-12-26 2027-01-15"),
            (Some("2026-12-01"), Some("2026-12-05"), "2026-12-01 2026-12-05"),
        ] {
            let (from, to) = period(when, until, today).unwrap();
            assert_eq!(format!("{from} {to}"), days, "{when:?} {until:?}");
        }
        for (when, until) in [(Some("3/4"), None), (Some("soon"), None), (None, Some("later"))] {
            let refused = period(when, until, today).unwrap_err();
            assert!(refused.user_text().contains("couldn't read that date"));
        }
    }
}
