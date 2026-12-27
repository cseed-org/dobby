//! The audit log in plain words.

use super::{
    names::Channels,
    pages::{DAYS, LEVELS},
};
use dobby_app::connectors::documents::notion_address;
use dobby_core::{
    access::AccessPolicy,
    action::known_tool,
    ids::{ChannelId, RoleId},
    schedule::Schedule,
};
use dobby_store::AuditEntry;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;

/// The names that Discord has now. Whatever is gone is shown by its ID.
#[derive(Default)]
pub struct Names {
    pub channels: Channels,
    pub roles: BTreeMap<RoleId, String>,
}

/// Every result, as it is kept and as people read it.
pub const OUTCOMES: [(&str, &str); 6] = [
    ("done", "Done"),
    ("pending", "Waiting for approval"),
    ("failed", "Failed"),
    ("unknown", "May have happened"),
    ("cancelled", "Cancelled"),
    ("expired", "Expired"),
];

pub fn outcome(entry: &AuditEntry) -> &str {
    let known = OUTCOMES.iter().find(|(kept, _)| *kept == entry.outcome);
    known.map_or(entry.outcome.as_str(), |(_, says)| says)
}

pub fn what(entry: &AuditEntry, names: &Names) -> String {
    let id = entry.subject.split_once(':').map_or("", |(_, id)| id);
    let channel = || id.parse().map_or_else(|_| id.to_owned(), |id| names.channels.name(id));
    // Numbered as on its card.
    let tool = entry.tool.as_deref().and_then(known_tool);
    let request = |did: &str| match tool {
        Some(tool) => format!("{did} request {id}: {}", tool.does),
        None => format!("{did} request {id}"),
    };
    match entry.action.as_str() {
        "setting.change" => setting(entry, names),
        "memory.on" => format!("Turned on memory of {}", channel()),
        "memory.off" => format!("Turned off memory of {} and deleted it", channel()),
        "action.propose" => request("Asked for approval of"),
        "action.approve" => request("Approved"),
        "action.cancel" => request("Cancelled"),
        "action.reject" => request("Rejected"),
        "action.execute" => match tool {
            Some(tool) if entry.outcome == "done" => format!("{} (request {id})", tool.did),
            Some(tool) => format!("Tried to {} (request {id})", tool.does),
            None => request("Carried out"),
        },
        "action.close" => request("Closed"),
        "task.add" => format!("Added task {id}"),
        "task.hand_over" => format!("Offered task {id} to someone else"),
        "task.accept" => format!("Accepted task {id}"),
        "task.decline" => format!("Declined task {id}"),
        "task.done" => format!("Finished task {id}"),
        "task.remove" => format!("Deleted task {id}"),
        "recording.start" => {
            format!("Started {} and confirmed that everyone agreed", recording(id))
        }
        "recording.go_on" => {
            format!("Went on with {} and confirmed that everyone agreed", recording(id))
        }
        "recording.stop" => format!("Ended {}", recording(id)),
        "recording.drop" => format!(
            "Deleted {}: speech to text didn't start, or nothing waited for its notes any more",
            recording(id)
        ),
        other => format!("{other} {}", entry.subject),
    }
}

/// With the dashboard's ID of its meeting.
fn recording(id: &str) -> String {
    match id.split_once(':') {
        Some((id, meeting)) if !meeting.is_empty() => format!("recording {id} (meeting {meeting})"),
        Some((id, _)) => format!("recording {id}"),
        None => format!("recording {id}"),
    }
}

fn read<T: DeserializeOwned>(value: Option<&String>) -> Option<T> {
    serde_json::from_str(value?).ok()
}

fn setting(entry: &AuditEntry, names: &Names) -> String {
    let (before, after) = (entry.before.as_ref(), entry.after.as_ref());
    let title = match entry.subject.as_str() {
        "access_policy" => "Who may use Dobby",
        "time_zone" => "Time zone",
        "digest_channel" => "Channel of the weekly digest",
        "digest_schedule" => "Time of the weekly digest",
        "late_event_channel" => "Channel for late events",
        "approvals_channel" => "Channel for approvals",
        "instagram.dm_relay" => "Channel for Instagram messages",
        "onboarding_checklist" => "Steps for new officers",
        "onboarding_links" => "Links for new officers",
        "notion.parent_page" => "Notion page for new notes",
        "memory.guild" => "Server with the channels Dobby remembers",
        other => other,
    };
    // From before values were kept, or one that isn't kept.
    if before.is_none() && after.is_none() {
        return format!("{title}: changed");
    }
    if entry.subject == "access_policy" {
        let changes =
            levels(&read(before).unwrap_or_default(), &read(after).unwrap_or_default(), names);
        return format!("{title}: {}", changes.join(", "));
    }
    let shown = |value: Option<&String>| -> String {
        let shown = match entry.subject.as_str() {
            "time_zone" => read(value),
            "notion.parent_page" => read::<String>(value).map(|id| notion_address(&id)),
            "digest_schedule" => read(value).map(|schedule| time(&schedule)),
            "instagram.dm_relay" => read::<Value>(value)
                .and_then(|relay| relay["channel"].as_str()?.parse().ok())
                .map(|channel| names.channels.name(channel)),
            _ => read::<Option<ChannelId>>(value)
                .flatten()
                .map(|channel| names.channels.name(channel)),
        };
        shown.unwrap_or_else(|| "not set".into())
    };
    format!("{title}: {} → {}", shown(before), shown(after))
}

fn time(schedule: &Schedule) -> String {
    let Schedule::Week { zone, day, time } = schedule else {
        return "another time".into();
    };
    let day = DAYS.into_iter().find(|(_, known)| known == day).map_or("", |(name, _)| name);
    format!("{day} {} ({zone})", time.strftime("%H:%M"))
}

/// What changed for each role.
fn levels(before: &AccessPolicy, after: &AccessPolicy, names: &Names) -> Vec<String> {
    let all = [before, after]
        .into_iter()
        .flat_map(|policy| [&policy.member, &policy.officer, &policy.director, &policy.leadership]);
    let mut roles: Vec<RoleId> = all.flatten().copied().collect();
    roles.sort();
    roles.dedup();
    let level = |policy: &AccessPolicy, role| {
        let level = policy.level(&[role].into());
        LEVELS.into_iter().find(|(_, known)| *known == level).map_or("", |(name, _)| name)
    };
    let changed = roles.into_iter().filter_map(|role| {
        let (old, new) = (level(before, role), level(after, role));
        let name = names.roles.get(&role).cloned().unwrap_or_else(|| format!("Role {role}"));
        (old != new).then(|| format!("{name}: {old} → {new}"))
    });
    changed.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;

    #[test]
    fn everything_dobby_logs_reads_as_a_sentence() {
        let entry = |action: &str, subject: &str, values: Option<(&str, &str)>| AuditEntry {
            at: Timestamp::UNIX_EPOCH,
            actor: None,
            action: action.into(),
            subject: subject.into(),
            outcome: "done".into(),
            tool: None,
            before: values.map(|(before, _)| before.into()),
            after: values.map(|(_, after)| after.into()),
        };
        let names = Names::default();
        for (action, subject, values, says) in [
            ("memory.off", "channel:7", None, "Turned off memory of Channel 7 and deleted it"),
            ("action.propose", "action:3", None, "Asked for approval of request 3"),
            ("action.approve", "action:3", None, "Approved request 3"),
            ("action.cancel", "action:3", None, "Cancelled request 3"),
            ("action.execute", "action:3", None, "Carried out request 3"),
            ("action.reject", "action:3", None, "Rejected request 3"),
            ("action.close", "action:3", None, "Closed request 3"),
            ("task.add", "task:4", None, "Added task 4"),
            ("task.hand_over", "task:4", None, "Offered task 4 to someone else"),
            ("task.accept", "task:4", None, "Accepted task 4"),
            ("task.decline", "task:4", None, "Declined task 4"),
            ("task.done", "task:4", None, "Finished task 4"),
            ("task.remove", "task:4", None, "Deleted task 4"),
            ("something.new", "thing:5", None, "something.new thing:5"),
            ("setting.change", "time_zone", None, "Time zone: changed"),
            ("setting.change", "time_zone", Some(("\"UTC\"", "?")), "Time zone: UTC → not set"),
            (
                "setting.change",
                "digest_schedule",
                Some(("null", r#"{"every":"minutes","minutes":5}"#)),
                "Time of the weekly digest: not set → another time",
            ),
            (
                "setting.change",
                "access_policy",
                Some(("{}", r#"{"officer":["50"]}"#)),
                "Who may use Dobby: Role 50: No access → Officer",
            ),
        ] {
            assert_eq!(what(&entry(action, subject, values), &names), says);
        }
        for (action, outcome, says) in [
            ("action.propose", "pending", "Asked for approval of request 3: share a file in Drive"),
            ("action.approve", "done", "Approved request 3: share a file in Drive"),
            ("action.reject", "cancelled", "Rejected request 3: share a file in Drive"),
            ("action.execute", "done", "Shared a file in Drive (request 3)"),
            ("action.execute", "unknown", "Tried to share a file in Drive (request 3)"),
            ("action.close", "expired", "Closed request 3: share a file in Drive"),
        ] {
            let entry = AuditEntry {
                tool: Some("share_document".into()),
                outcome: outcome.into(),
                ..entry(action, "action:3", None)
            };
            assert_eq!(what(&entry, &names), says);
        }
    }

    #[test]
    fn results_are_words_that_people_use() {
        let mut entry = AuditEntry {
            at: Timestamp::UNIX_EPOCH,
            actor: None,
            action: String::new(),
            subject: String::new(),
            outcome: String::new(),
            tool: None,
            before: None,
            after: None,
        };
        for (kept, says) in [
            ("done", "Done"),
            ("pending", "Waiting for approval"),
            ("failed", "Failed"),
            ("unknown", "May have happened"),
            ("cancelled", "Cancelled"),
            ("expired", "Expired"),
            ("new", "new"),
        ] {
            entry.outcome = kept.into();
            assert_eq!(outcome(&entry), says);
        }
    }
}
