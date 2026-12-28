//! What the simulated dashboard has saved, and how it shows it.

use super::{SCOPES, World};
use serde_json::{Map, Value, json};

/// How many changes one answer lists.
const CHANGES: usize = 500;

pub struct Record {
    pub kind: &'static str,
    /// The officer whose request it is, by their ID on the dashboard.
    pub owner: Option<String>,
    pub fields: Value,
    is_deleted: bool,
}

impl Record {
    pub fn id(&self) -> &str {
        self.text("id")
    }

    /// Empty if there is none.
    pub fn text(&self, field: &str) -> &str {
        self.fields[field].as_str().unwrap_or_default()
    }
}

/// Every field of an answer, as in a record that was just made.
pub fn blank(kind: &str) -> Value {
    match kind {
        "officer" => json!({"discordId": null, "name": "", "teams": [], "active": true,
            "pending": false}),
        "event" => json!({"name": "", "status": "published", "startsAt": null, "endsAt": null,
            "tentativeFrom": null, "tentativeTo": null, "location": null, "capacity": null,
            "lumaUrl": null, "lead": null, "hosts": [], "hostTeams": [],
            "design": {"indicator": "not-needed", "open": 0, "dueDate": null},
            "purchases": {"waiting": 0, "approved": 0, "done": 0, "neededBy": null},
            "rsvps": {"registered": 0, "checkedIn": 0}}),
        "program" => json!({"name": "", "track": "Software", "weekday": 2, "startTime": "18:00",
            "durationMin": 60, "location": "", "startsOn": "2026-09-01", "endsOn": "2027-06-01",
            "exceptions": []}),
        "project" => json!({"name": "", "description": "", "track": "Software",
            "stage": "Building", "cohort": "Synthetic cohort"}),
        "meeting" => json!({"calendarKey": "internal", "title": "", "startsAt": null,
            "endsAt": null, "allDay": false, "tentativeFrom": null, "tentativeTo": null,
            "location": "", "kind": "meeting", "done": false, "sourceKind": "manual",
            "sourceId": null, "sendInvites": false, "editable": true,
            "guests": {"officers": [], "teams": [], "everyone": false, "emails": 0}}),
        "purchase_request" => json!({"number": "", "type": "", "title": "", "vendor": "",
            "status": "draft", "totalCents": 0, "eventId": null, "neededBy": null,
            "submittedAt": null, "decidedAt": null, "comment": null, "attachments": 0}),
        "design_request" => json!({"title": "", "type": "", "stage": "new", "urgency": "normal",
            "dueDate": null, "eventId": null, "assignee": null}),
        "meeting_note" => json!({"title": "", "kind": "in_person", "status": "draft",
            "recording": null, "reason": null, "startsAt": null, "endsAt": null, "event": null,
            "attendees": [], "restricted": false, "textEdited": false, "result": null}),
        _ => panic!("there are no {kind} records"),
    }
}

pub fn merge(into: &mut Value, fields: &Value) {
    for (name, value) in fields.as_object().into_iter().flatten() {
        into[name] = value.clone();
    }
}

fn earlier(a: Option<String>, b: &str) -> Option<String> {
    if b.is_empty() || a.as_deref().is_some_and(|a| a <= b) { a } else { Some(b.to_owned()) }
}

impl World {
    pub fn all(&self, kind: &str) -> impl DoubleEndedIterator<Item = &Record> {
        self.records.iter().filter(move |record| record.kind == kind && !record.is_deleted)
    }

    pub fn record(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|record| record.id() == id && !record.is_deleted)
    }

    /// Saves a new record, and returns its ID.
    pub fn add(&mut self, kind: &'static str, owner: Option<String>, fields: &Value) -> String {
        let id = format!("{kind}-{}", self.records.len() + 1);
        let mut all = blank(kind);
        merge(&mut all, fields);
        all["id"] = id.clone().into();
        all["updatedAt"] = self.save_time().into();
        self.records.push(Record { kind, owner, fields: all, is_deleted: false });
        self.note_change(&id);
        id
    }

    /// Returns whether there is such a record.
    pub fn change(&mut self, id: &str, fields: &Value) -> bool {
        let time = self.save_time();
        let Some(record) = self.records.iter_mut().find(|known| known.id() == id) else {
            return false;
        };
        if record.is_deleted {
            return false;
        }
        merge(&mut record.fields, fields);
        record.fields["updatedAt"] = time.into();
        self.note_change(id);
        true
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let known = self.records.iter_mut().find(|known| known.id() == id && !known.is_deleted);
        let Some(record) = known else { return false };
        record.is_deleted = true;
        self.note_change(id);
        true
    }

    fn note_change(&mut self, id: &str) {
        let Some(record) = self.records.iter().find(|record| record.id() == id) else { return };
        // The dashboard's list of changes has no meeting notes.
        if record.kind == "meeting_note" {
            return;
        }
        let is_request = matches!(record.kind, "purchase_request" | "design_request");
        // Private to its requester until it is submitted.
        if record.text("status") == "draft" && is_request {
            return;
        }
        let event = record.text("eventId").to_owned();
        self.changes.push(json!({"type": record.kind, "id": id, "officerId": record.owner}));
        if !event.is_empty() {
            self.changes.push(json!({"type": "event", "id": event, "officerId": null}));
        }
    }

    /// What changed since `cursor`, each once.
    pub fn changes_since(&self, cursor: Option<&str>) -> Value {
        let last = self.changes.len();
        let seen = cursor.and_then(|cursor| cursor.strip_prefix("change-")?.parse::<usize>().ok());
        let Some(seen) = seen.filter(|seen| *seen <= last) else {
            let cursor = format!("change-{last}");
            return json!({"items": [], "cursor": cursor, "more": false, "reset": true});
        };
        let until = last.min(seen + CHANGES);
        let mut items: Vec<&Value> = Vec::new();
        let sees_requests = self.scopes.contains(&SCOPES[2]);
        for change in &self.changes[seen..until] {
            let is_request = change["type"].as_str().is_some_and(|it| it.ends_with("_request"));
            if is_request && !sees_requests {
                continue;
            }
            if !items.contains(&change) {
                items.push(change);
            }
        }
        let cursor = format!("change-{until}");
        json!({"items": items, "cursor": cursor, "more": until < last, "reset": false})
    }

    /// The record as an answer has it.
    pub fn view(&self, record: &Record) -> Value {
        let mut fields = record.fields.clone();
        match record.kind {
            "event" => self.add_needs(record.id(), &mut fields),
            "officer" => {
                let is_active = fields["active"] == true;
                let shown = fields.as_object_mut().unwrap();
                keep(shown, &["id", "discordId", "name", "teams", "active"]);
                if !is_active {
                    merge(
                        &mut fields,
                        &json!({"discordId": null, "name": "Former officer", "teams": []}),
                    );
                }
            }
            "program" => {
                fields.as_object_mut().unwrap().remove("updatedAt");
            }
            // The dashboard leaves out the description.
            "meeting" => {
                let shown = fields.as_object_mut().unwrap();
                shown.remove("description");
                let invitees = shown.remove("invitees").unwrap_or_default();
                shown.insert("guests".into(), self.guests(&invitees));
            }
            _ => {}
        }
        fields
    }

    /// The name of a team that an officer is in.
    pub fn team(&self, id: &Value) -> Option<Value> {
        let teams = self.all("officer").filter_map(|officer| officer.fields["teams"].as_array());
        teams.flatten().find(|team| team["id"] == *id).map(|team| team["name"].clone())
    }

    /// Names officers and teams, and only counts the guests invited by email.
    fn guests(&self, invitees: &Value) -> Value {
        let (mut officers, mut teams, mut everyone, mut emails) = (vec![], vec![], false, 0);
        for invitee in invitees.as_array().into_iter().flatten() {
            let id = &invitee["ref"];
            match invitee["kind"].as_str() {
                Some("user") => {
                    let officer = self.record(id.as_str().unwrap_or_default());
                    let officer = officer.filter(|officer| officer.fields["active"] == true);
                    let name = officer.map_or("Former officer", |officer| officer.text("name"));
                    officers.push(json!({"id": id, "name": name}));
                }
                Some("subteam") => teams.push(json!({"id": id, "name": self.team(id)})),
                Some("all") => everyone = true,
                _ => emails += 1,
            }
        }
        json!({"officers": officers, "teams": teams, "everyone": everyone, "emails": emails})
    }

    /// Adds what the event's requests say to what the test gave it.
    fn add_needs(&self, id: &str, event: &mut Value) {
        let count = |value: &Value| value.as_u64().unwrap();
        let day = |value: &Value| value.as_str().map(str::to_owned);
        let (design, purchases) = (&event["design"], &event["purchases"]);
        let (mut open, mut due) = (count(&design["open"]), day(&design["dueDate"]));
        let mut indicator = design["indicator"].clone();
        for request in self.all("design_request").filter(|it| it.text("eventId") == id) {
            if request.text("stage") == "delivered" {
                if indicator != "requested" {
                    indicator = "done".into();
                }
            } else {
                open += 1;
                indicator = "requested".into();
                due = earlier(due, request.text("dueDate"));
            }
        }
        let (mut waiting, mut approved) =
            (count(&purchases["waiting"]), count(&purchases["approved"]));
        let (mut done, mut needed) = (count(&purchases["done"]), day(&purchases["neededBy"]));
        for request in self.all("purchase_request").filter(|it| it.text("eventId") == id) {
            match request.text("status") {
                "submitted" => waiting += 1,
                "approved" | "fulfilling" => approved += 1,
                "fulfilled" | "reimbursed" | "closed" => {
                    done += 1;
                    continue;
                }
                _ => continue,
            }
            needed = earlier(needed, request.text("neededBy"));
        }
        event["design"] = json!({"indicator": indicator, "open": open, "dueDate": due});
        event["purchases"] = json!({"waiting": waiting, "approved": approved, "done": done,
            "neededBy": needed});
    }
}

fn keep(fields: &mut Map<String, Value>, names: &[&str]) {
    fields.retain(|name, _| names.contains(&name.as_str()));
}
