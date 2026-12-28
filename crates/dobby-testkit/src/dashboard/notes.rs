//! The simulated dashboard's meeting notes: the drafts, and what Dobby files in them.

use super::{
    Record, World,
    dates::{need_readable, time},
    routes::{Answer, Call, Refusal, invalid, need_one_of, need_text, no_route, over, wrong},
};
use axum::http::Method;
use dobby_core::ports::dashboard::{MeetingResult, NoteItem};
use jiff::SignedDuration;
use serde_json::{Value, json};

const NOTE: &str = "meeting_note";
const LONGEST: SignedDuration = SignedDuration::from_hours(24);
const MAX_TITLE: usize = 200;
const MAX_REASON: usize = 200;
const MAX_SUMMARY: usize = 4000;

impl World {
    /// Another officer's notes are not there.
    pub fn meeting_note(&self, id: &str, officer: &str) -> Answer {
        let note = self.own(NOTE, id, officer)?;
        let is_draft = note["status"] == "draft";
        let draft = is_draft.then(|| {
            json!({"title": note["title"], "kind": note["kind"], "startsAt": note["startsAt"],
                "endsAt": note["endsAt"], "event": note["event"], "attendees": note["attendees"],
                "restricted": note["restricted"], "textEdited": note["textEdited"]})
        });
        let url = format!("https://dashboard.example.org/meeting-notes?id={id}");
        Ok(json!({"meeting": {"id": id, "status": note["status"], "recording": note["recording"],
            "url": url, "updatedAt": note["updatedAt"], "draft": draft}}))
    }

    pub fn write_note(&mut self, method: &Method, call: &Call<'_>, officer: &str) -> Answer {
        let id = match (method.as_str(), &call.path[1..]) {
            ("POST", []) => {
                let sent = new_note(call)?;
                self.once(call, officer, |world| {
                    let id = sent["eventId"].as_str().unwrap_or_default();
                    let event = world.record(id).filter(|record| record.kind == "event");
                    let event = event.map(|event| json!({"id": id, "name": event.text("name")}));
                    let fields = json!({"title": sent["title"], "kind": "discord",
                        "recording": sent["recording"], "restricted": sent["restricted"],
                        "startsAt": sent["startsAt"], "endsAt": sent["endsAt"], "event": event,
                        "attendees": world.with_attendees(&json!([]), &sent)});
                    Ok(world.add(NOTE, Some(officer.into()), &fields))
                })?
            }
            ("PUT", [id, "state"]) => {
                self.own(NOTE, id, officer)?;
                let sent = state(call)?;
                self.once(call, officer, |world| {
                    let note = world.own_draft(id, officer)?;
                    if note["recording"] == "done" {
                        return Err(over("done"));
                    }
                    let reason = &sent["reason"];
                    world.change(id, &json!({"recording": sent["recording"], "reason": reason}));
                    Ok((*id).to_owned())
                })?
            }
            ("PUT", [id, "result"]) => {
                self.own(NOTE, id, officer)?;
                let sent = result(call)?;
                self.once(call, officer, |world| {
                    let note = world.own_draft(id, officer)?;
                    if !note["result"].is_null() && note["textEdited"] == true {
                        return Err(over("edited"));
                    }
                    let mut fields = json!({"recording": "done", "reason": null,
                        "attendees": world.with_attendees(&note["attendees"], &sent),
                        "result": world.as_saved(&sent)});
                    // The real one also replaces a time that Dobby gave it before.
                    for name in ["startsAt", "endsAt"] {
                        if note[name].is_null() {
                            fields[name] = sent[name].clone();
                        }
                    }
                    world.change(id, &fields);
                    Ok((*id).to_owned())
                })?
            }
            _ => return Err(no_route()),
        };
        self.meeting_note(&id, officer)
    }

    /// Dobby changes nothing that is shared or private.
    fn own_draft(&self, id: &str, officer: &str) -> Answer {
        let note = self.own(NOTE, id, officer)?;
        if note["status"] == "draft" { Ok(note) } else { Err(over("not_draft")) }
    }

    /// Those who were there before, and the active officers in `sent`, each once.
    fn with_attendees(&self, before: &Value, sent: &Value) -> Value {
        let mut all = before.as_array().cloned().unwrap_or_default();
        for id in list(sent, "attendeeIds") {
            let officer = self.all("officer").find(|officer| officer.fields["id"] == *id);
            let is_active = |officer: &&Record| officer.fields["active"] == true;
            let Some(officer) = officer.filter(is_active) else { continue };
            if all.iter().all(|known| known["id"] != *id) {
                all.push(json!({"id": id, "name": officer.text("name")}));
            }
        }
        all.into()
    }

    /// Without web addresses, and without links to what doesn't exist.
    fn as_saved(&self, sent: &Value) -> Value {
        let mut result = sent.clone();
        for item in result["items"].as_array_mut().into_iter().flatten() {
            let text = item["text"].as_str().unwrap_or_default();
            let words = text.split_whitespace().filter(|word| !word.contains("://"));
            item["text"] = words.collect::<Vec<_>>().join(" ").into();
            for (name, kind) in [("eventIds", "event"), ("projectIds", "project")] {
                let is_known = |id: &&Value| {
                    let record = self.record(id.as_str().unwrap_or_default());
                    record.is_some_and(|record| record.kind == kind)
                };
                item[name] = list(item, name).iter().filter(is_known).cloned().collect();
            }
        }
        result
    }
}

/// Empty if there is none.
fn list<'a>(fields: &'a Value, name: &str) -> &'a [Value] {
    fields[name].as_array().map_or(&[], Vec::as_slice)
}

/// Text of at most `most` characters.
fn is_text(value: &Value, most: usize) -> bool {
    value.as_str().is_some_and(|text| text.chars().count() <= most)
}

/// A list of at most `most`, each of which `fits`. It can be missing.
fn need_list(
    fields: &Value,
    name: &str,
    most: usize,
    fits: impl Fn(&Value) -> bool,
) -> Result<(), Refusal> {
    let is_list = fields[name].is_null() || fields[name].is_array();
    let all = list(fields, name);
    if is_list && all.len() <= most && all.iter().all(fits) {
        return Ok(());
    }
    Err(wrong(format!("{name} is too long, or has something else in it")))
}

fn need_times(sent: &Value) -> Result<(), Refusal> {
    need_readable(sent, false)?;
    match time(&sent["startsAt"]).zip(time(&sent["endsAt"])) {
        Some((start, end)) if end < start || end.duration_since(start) > LONGEST => Err(invalid()),
        _ => Ok(()),
    }
}

fn new_note(call: &Call<'_>) -> Answer {
    let allowed =
        ["title", "startsAt", "endsAt", "recording", "restricted", "attendeeIds", "eventId"];
    let sent = call.fields(&allowed)?;
    need_text(&sent, &["title", "startsAt", "recording"])?;
    need_one_of(&sent, "recording", &["recording", "processing"])?;
    if !is_text(&sent["title"], MAX_TITLE) || !sent["restricted"].is_boolean() {
        return Err(wrong("a title that is too long, or nobody said whether it is restricted"));
    }
    need_list(&sent, "attendeeIds", MeetingResult::MAX_ATTENDEES, Value::is_string)?;
    need_times(&sent)?;
    Ok(sent)
}

fn state(call: &Call<'_>) -> Answer {
    let sent = call.fields(&["recording", "reason"])?;
    need_text(&sent, &["recording"])?;
    need_one_of(&sent, "recording", &["recording", "processing", "failed"])?;
    let reason = &sent["reason"];
    let fits = if sent["recording"] == "failed" {
        reason != "" && is_text(reason, MAX_REASON)
    } else {
        reason.is_null()
    };
    if fits { Ok(sent) } else { Err(wrong("a reason belongs to what failed, and only there")) }
}

fn result(call: &Call<'_>) -> Answer {
    let allowed = ["startsAt", "endsAt", "attendeeIds", "summary", "gaps", "items"];
    let sent = call.fields(&allowed)?;
    if !is_text(&sent["summary"], MAX_SUMMARY) || !sent["items"].is_array() {
        return Err(wrong("no items, no summary, or one that is too long"));
    }
    need_list(&sent, "attendeeIds", MeetingResult::MAX_ATTENDEES, Value::is_string)?;
    let is_gap = |gap: &Value| is_text(gap, MeetingResult::MAX_GAP);
    need_list(&sent, "gaps", MeetingResult::MAX_GAPS, is_gap)?;
    need_list(&sent, "items", MeetingResult::MAX_ITEMS, is_item)?;
    need_times(&sent)?;
    Ok(sent)
}

fn is_item(item: &Value) -> bool {
    let allowed = ["kind", "certainty", "text", "owner", "due", "eventIds", "projectIds"];
    let is_known = |name: &String| allowed.contains(&name.as_str());
    let has_only_these = item.as_object().is_some_and(|fields| fields.keys().all(is_known));
    let is_detail = |name: &str| item[name].is_null() || is_text(&item[name], NoteItem::MAX_DETAIL);
    let has_links =
        |name: &str| need_list(item, name, NoteItem::MAX_LINKS, Value::is_string).is_ok();
    has_only_these
        && matches!(item["kind"].as_str(), Some("decision" | "update" | "task"))
        && matches!(item["certainty"].as_str(), Some("decided" | "proposed" | "unclear"))
        && item["text"].as_str().is_some_and(|text| !text.trim().is_empty())
        && is_text(&item["text"], NoteItem::MAX_TEXT)
        && is_detail("owner")
        && is_detail("due")
        && has_links("eventIds")
        && has_links("projectIds")
}
