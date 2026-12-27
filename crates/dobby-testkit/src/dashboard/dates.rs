//! The simulated dashboard's times and days: which ones it takes, and what is on a day.

use super::{
    World,
    records::{blank, merge},
    routes::{Answer, Call, Refusal, invalid, wrong},
};
use jiff::{SignedDuration, Timestamp, civil::Date, tz::TimeZone};
use serde_json::{Value, json};

/// The club's own zone. The calendar and tentative days use it, whatever zone an officer chose.
pub fn club_zone() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

/// How long an event without an end is in the calendar.
const EVENT_TIME: SignedDuration = SignedDuration::from_hours(1);

pub fn time(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

pub fn date(value: &Value) -> Option<Date> {
    value.as_str().filter(|text| text.len() == 10)?.parse().ok()
}

fn midnight(day: Date) -> Option<Timestamp> {
    Some(day.to_zoned_datetime(club_zone()).ok()?.timestamp())
}

/// When an event starts. One with only tentative days counts from the first of them.
pub fn event_start(event: &Value) -> Option<Timestamp> {
    time(&event["startsAt"]).or_else(|| midnight(date(&event["tentativeFrom"])?))
}

/// Refuses times and days that nobody can read. Only a meeting can start on a day without a time.
pub fn need_readable(fields: &Value, is_meeting: bool) -> Result<(), Refusal> {
    let is_readable = |name: &&str| {
        let value = &fields[*name];
        let is_day = date(value).is_some();
        value.is_null()
            || if name.starts_with("tentative") {
                is_day
            } else {
                time(value).is_some() || is_meeting && is_day
            }
    };
    let names = ["startsAt", "endsAt", "tentativeFrom", "tentativeTo"];
    match names.iter().find(|name| !is_readable(name)) {
        Some(name) => Err(wrong(format!("{name} can't be read"))),
        None => Ok(()),
    }
}

/// An optional day, such as when something is needed.
pub fn day(fields: &Value, name: &str) -> Result<Option<Date>, Refusal> {
    let value = &fields[name];
    if value.is_null() {
        return Ok(None);
    }
    date(value).map(Some).ok_or_else(|| wrong(format!("{name} is no date")))
}

/// Adds the dates that a meeting has after a change: a start ends the tentative days, and the other
/// way round.
pub fn with_meeting_dates(before: &Value, mut sent: Value) -> Answer {
    need_readable(&sent, true)?;
    let mut all = before.clone();
    merge(&mut all, &sent);
    let (start, end) = (&all["startsAt"], &all["endsAt"]);
    let dates = if start.is_null() {
        let (from, to) = (date(&all["tentativeFrom"]), date(&all["tentativeTo"]));
        if from.is_none() || to.is_none() || to < from {
            return Err(invalid());
        }
        json!({"startsAt": null, "endsAt": null, "allDay": true,
            "tentativeFrom": all["tentativeFrom"], "tentativeTo": all["tentativeTo"]})
    } else {
        let follows_from_start = sent["startsAt"].is_string() && !sent["allDay"].is_boolean();
        let is_day = if follows_from_start { date(start).is_some() } else { all["allDay"] == true };
        let is_in_order = if is_day {
            date(start).zip(date(end)).is_some_and(|(start, end)| end > start)
        } else {
            time(start).zip(time(end)).is_some_and(|(start, end)| end > start)
        };
        if !is_in_order {
            return Err(invalid());
        }
        json!({"startsAt": start, "endsAt": end, "allDay": is_day,
            "tentativeFrom": null, "tentativeTo": null})
    };
    merge(&mut sent, &dates);
    Ok(sent)
}

/// An event as the calendar has it, `None` when it was cancelled.
fn calendar_item(event: &Value) -> Option<Value> {
    if event["status"] == "cancelled" {
        return None;
    }
    let id = event["id"].as_str()?;
    let name = event["name"].as_str()?;
    let is_draft = event["status"] == "draft";
    let start = time(&event["startsAt"]);
    let end = time(&event["endsAt"]).or_else(|| Some(start? + EVENT_TIME));
    let end = end.filter(|_| start.is_some()).map(|end| end.to_string());
    let mut item = blank("meeting");
    merge(
        &mut item,
        &json!({"id": format!("event-{id}"), "calendarKey": "events",
            "title": if is_draft { format!("[Draft] {name}") } else { name.to_owned() },
            "startsAt": event["startsAt"], "endsAt": end, "allDay": start.is_none(),
            "tentativeFrom": event["tentativeFrom"], "tentativeTo": event["tentativeTo"],
            "location": event["location"].as_str().unwrap_or_default(), "sourceKind": "event",
            "sourceId": id, "sendInvites": true, "editable": false,
            "updatedAt": event["updatedAt"]}),
    );
    Some(item)
}

/// From when until when something is in the calendar.
fn span(item: &Value) -> Option<(Timestamp, Timestamp)> {
    if item["startsAt"].is_null() {
        let last = date(&item["tentativeTo"])?;
        return Some((midnight(date(&item["tentativeFrom"])?)?, midnight(last.tomorrow().ok()?)?));
    }
    let moment = |value: &Value| time(value).or_else(|| midnight(date(value)?));
    Some((moment(&item["startsAt"])?, moment(&item["endsAt"])?))
}

impl World {
    /// Meetings and events. The dates of weekly programs, which the real one also lists, are left out.
    pub fn calendar(&self, call: &Call<'_>) -> Answer {
        call.only_queries(&["from", "to"])?;
        let day = |name: &str| call.query(name).and_then(|day| day.parse::<Date>().ok());
        let (Some(from), Some(to)) = (day("from"), day("to")) else {
            return Err(wrong("from and to must be dates"));
        };
        if from >= to || (to - from).get_days() > 366 {
            return Err(wrong("from must be before to, by at most 366 days"));
        }
        let mut items = self.list("meeting");
        items.extend(self.list("event").iter().filter_map(calendar_item));
        items.retain(|item| {
            let is_in = |(start, end)| Some(start) < midnight(to) && Some(end) > midnight(from);
            span(item).is_some_and(is_in)
        });
        Ok(json!({"items": items}))
    }
}
