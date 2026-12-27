//! The simulated dashboard's events: its list of them, and what it checks before it changes one.

use super::{
    World,
    dates::{club_zone, date, event_start, need_readable, time},
    records::merge,
    routes::{Answer, Call, invalid, refuse, wrong},
};
use jiff::{Timestamp, civil::Date};
use serde_json::{Value, json};

impl World {
    /// The latest start first. An event without any date is not listed.
    pub fn events(&self, call: &Call<'_>) -> Answer {
        call.only_queries(&["when", "q", "from", "to", "limit", "cursor"])?;
        let when = call.query("when").unwrap_or("all");
        if !matches!(when, "upcoming" | "past" | "all") {
            return Err(wrong("an unknown when"));
        }
        let limit = call.query("limit").map_or(Ok(50), str::parse::<usize>);
        let limit = limit.ok().filter(|limit| (1..=100).contains(limit));
        let limit = limit.ok_or_else(|| wrong("limit is not 1 to 100"))?;
        let day = |name: &str| {
            let day = call.query(name).map(str::parse::<Date>).transpose();
            day.map_err(|_| wrong(format!("{name} is no date")))
        };
        let (from, to) = (day("from")?, day("to")?);
        let search = call.query("q").unwrap_or_default().to_lowercase();
        let zone = if call.officer.is_some() { self.zone.clone() } else { club_zone() };
        let dated = |event: Value| Some((event_start(&event)?, event));
        let mut events: Vec<(Timestamp, Value)> =
            self.list("event").into_iter().filter_map(dated).collect();
        events.retain(|(start, event)| {
            let day = start.to_zoned_datetime(zone.clone()).date();
            let has = |field: &str| {
                event[field].as_str().unwrap_or_default().to_lowercase().contains(&search)
            };
            (when == "all" || (*start < self.now) == (when == "past"))
                && from.is_none_or(|from| day >= from)
                && to.is_none_or(|to| day <= to)
                && (has("name") || has("location"))
        });
        events.sort_by_key(|(start, _)| std::cmp::Reverse(*start));
        let skip = call.query("cursor").map_or(Ok(0), str::parse::<usize>);
        let skip = skip.map_err(|_| wrong("a cursor that was never given"))?;
        let next = (events.len() > skip + limit).then(|| (skip + limit).to_string());
        let page: Vec<_> =
            events.into_iter().skip(skip).take(limit).map(|(_, event)| event).collect();
        Ok(json!({"items": page, "nextCursor": next}))
    }

    /// The fields that this change gives the event, or the dashboard's refusal. People can cause each
    /// of these except a time that can't be read.
    pub fn event_change(&self, id: &str, officer: &str, sent: Value) -> Answer {
        need_readable(&sent, false)?;
        let has_name = sent["name"].as_str().is_some_and(|name| !name.trim().is_empty());
        let has_capacity = sent["capacity"].as_u64().is_some_and(|it| (1..=100_000).contains(&it));
        if sent.get("name").is_some() && !has_name || !sent["capacity"].is_null() && !has_capacity {
            return Err(invalid());
        }
        let event = &self.record(id).unwrap().fields;
        let mut change = self.with_hosts(event, sent)?;
        let mut all = event.clone();
        merge(&mut all, &change);
        if all["lead"].is_null() || all["hostTeams"].as_array().is_none_or(Vec::is_empty) {
            return Err(invalid());
        }
        // A start that the change removes still counts here.
        let start = time(&change["startsAt"]).or_else(|| time(&event["startsAt"]));
        if start.zip(time(&all["endsAt"])).is_some_and(|(start, end)| end < start) {
            return Err(invalid());
        }
        let lead = &event["lead"]["id"];
        let may_hand_over = lead.is_null()
            || lead == officer
            || self.record(officer).is_some_and(|it| it.fields["settings"] == true);
        if all["lead"]["id"] != *lead && !may_hand_over {
            return Err(refuse(403, "forbidden"));
        }
        let (from, to) = (date(&all["tentativeFrom"]), date(&all["tentativeTo"]));
        if all["startsAt"].is_null() && (from.is_none() || to.is_none() || to < from) {
            return Err(invalid());
        }
        if change["startsAt"].is_string() {
            change["tentativeFrom"] = Value::Null;
            change["tentativeTo"] = Value::Null;
        } else if change.get("startsAt").is_some() {
            change["endsAt"] = Value::Null;
        } else if !all["startsAt"].is_null()
            && (change["tentativeFrom"].is_string() || change["tentativeTo"].is_string())
        {
            return Err(invalid());
        }
        Ok(change)
    }

    /// Puts names to the officers and teams that host the event. Who hosts it already may stay, also
    /// after they left.
    fn with_hosts(&self, event: &Value, mut sent: Value) -> Answer {
        let named = |list: &Value, id: &Value| {
            list.as_array().into_iter().flatten().find(|known| known["id"] == *id).cloned()
        };
        let officer = |id: &Value| -> Answer {
            if event["lead"]["id"] == *id {
                return Ok(event["lead"].clone());
            }
            let known = self.all("officer").find(|officer| *id == *officer.id());
            let known = known.filter(|officer| officer.fields["active"] == true);
            let known = known.map(|officer| json!({"id": id, "name": officer.text("name")}));
            known.or_else(|| named(&event["hosts"], id)).ok_or_else(invalid)
        };
        let team = |id: &Value| -> Answer {
            let events = self.all("event").map(|it| &it.fields["hostTeams"]);
            let mut lists = self.all("officer").map(|it| &it.fields["teams"]).chain(events);
            lists.find_map(|teams| named(teams, id)).ok_or_else(invalid)
        };
        let all = |ids: &Value, find: &dyn Fn(&Value) -> Answer| {
            ids.as_array().into_iter().flatten().map(find).collect::<Result<Vec<_>, _>>()
        };
        let fields = sent.as_object_mut().unwrap();
        let mut lead = event["lead"].clone();
        if let Some(id) = fields.remove("hostUserId") {
            lead = officer(&id)?;
            fields.insert("lead".into(), lead.clone());
        }
        let mut hosts = event["hosts"].as_array().cloned().unwrap_or_default();
        if let Some(ids) = fields.remove("hostOfficerIds") {
            hosts = all(&ids, &officer)?;
        }
        if !lead.is_null() {
            // The lead is always the first of them.
            hosts.retain(|host| host["id"] != lead["id"]);
            hosts.insert(0, lead);
        }
        fields.insert("hosts".into(), hosts.into());
        if let Some(ids) = fields.remove("hostTeamIds") {
            fields.insert("hostTeams".into(), all(&ids, &team)?.into());
        }
        Ok(sent)
    }
}
