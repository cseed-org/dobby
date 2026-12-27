//! What a meeting is about: an event or a project on the dashboard. Never guessed.

use crate::{App, features::tasks::plain};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::UserId,
    ports::dashboard::{EventQuery, EventStatus, EventTime, NoteTarget, Reader},
};
use jiff::{ToSpan, civil::Date};

/// How long after an event people still talk about it.
const DAYS_BACK: i64 = 60;
const MAX_SUGGESTIONS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    pub target: NoteTarget,
    pub name: Sensitive,
}

/// The events and projects that this officer can choose from: first what comes soonest, then what is over.
pub async fn topics(app: &App, officer: UserId) -> Result<Vec<Topic>> {
    let today: Date = app.time_zone().await?.to_datetime(app.now()).date();
    let (dashboard, reader) = (&app.services.dashboard, Reader::Officer(officer));
    // Without dates: a search between two leaves out the events that have none yet.
    let mut events = dashboard.events(reader, &EventQuery::default()).await?;
    events.reverse();
    let from = Some(today.saturating_sub(DAYS_BACK.days()));
    let past = EventQuery { when: EventTime::Past, from, ..EventQuery::default() };
    events.extend(dashboard.events(reader, &past).await?);
    events.retain(|event| event.status != EventStatus::Cancelled);
    let events = events.into_iter().map(|it| (NoteTarget::Event(it.id), it.name));
    let projects = dashboard.projects(reader).await?;
    let projects = projects.into_iter().map(|it| (NoteTarget::Project(it.id), it.name));
    Ok(events.chain(projects).map(|(target, name)| Topic { target, name }).collect())
}

/// Whether its name may be said where others than officers read: not that of an event that isn't published yet.
/// In doubt no.
pub async fn is_public(app: &App, officer: UserId, target: &NoteTarget) -> bool {
    let NoteTarget::Event(id) = target else { return true };
    let event = app.services.dashboard.event(Reader::Officer(officer), id).await;
    let event =
        event.inspect_err(|error| tracing::warn!(%error, "an event stays without its name"));
    let status = event.ok().flatten().map(|event| event.status);
    matches!(status, Some(EventStatus::Published | EventStatus::Completed))
}

/// Words that are in no name, or in any.
const EMPTY_WORDS: [&str; 8] = ["the", "a", "an", "our", "this", "event", "project", "meeting"];

/// Whether nobody can tell from this which one is meant, as with "the event".
pub fn says_nothing(name: &str) -> bool {
    let name = normal(name);
    words(&name).all(|word| EMPTY_WORDS.contains(&word))
}

/// The one that people mean with `name`, if only one can be meant: the one with that name, or the only one
/// whose name has all these words. What the meeting is `about` comes first.
pub fn choose(name: &str, about: Option<&Topic>, topics: &[Topic]) -> Option<Topic> {
    let wanted = normal(name);
    let words: Vec<&str> = words(&wanted).filter(|word| !EMPTY_WORDS.contains(word)).collect();
    if words.is_empty() {
        return about.filter(|_| !wanted.is_empty()).cloned();
    }
    let exact: Vec<_> = topics.iter().filter(|it| normal(it.name.expose()) == wanted).collect();
    if let [topic] = exact[..] {
        return Some(topic.clone());
    }
    let fits = |topic: &&Topic| {
        let name = normal(topic.name.expose());
        words.iter().all(|word| self::words(&name).any(|known| known == *word))
    };
    if let Some(about) = about.filter(|about| exact.is_empty() && fits(about)) {
        return Some(about.clone());
    }
    let mut fitting = topics.iter().filter(fits);
    fitting.next().filter(|_| exact.is_empty() && fitting.next().is_none()).cloned()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
}

/// The one with exactly this name, or an error that asks for another.
pub async fn find(app: &App, officer: UserId, name: &str) -> Result<Topic> {
    let refuse = |text: String| {
        Err(Error::new(ErrorKind::InvalidInput, "looking for what a meeting is about").asking(text))
    };
    let wanted = normal(name);
    let mut topics = topics(app, officer).await?;
    topics.retain(|topic| !wanted.is_empty() && normal(topic.name.expose()).contains(&wanted));
    let mut exact = topics.iter().filter(|topic| normal(topic.name.expose()) == wanted);
    match (exact.next(), exact.next()) {
        (Some(topic), None) => return Ok(topic.clone()),
        (Some(_), Some(_)) => {
            return refuse(
                "Several events or projects have that name, so nothing was started. Leave it out."
                    .into(),
            );
        }
        _ => {}
    }
    if topics.is_empty() {
        return refuse(
            "Dobby found no event or project with that name, so nothing was started. Use its name \
             on the dashboard, or leave it out."
                .into(),
        );
    }
    let close = topics.iter().take(MAX_SUGGESTIONS);
    let close: Vec<_> = close.map(|it| format!("\n- {}", plain(it.name.expose()))).collect();
    refuse(format!("Which one? Nothing was started. Use its full name:{}", close.concat()))
}

pub fn normal(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_people_call_it_is_matched_only_when_nothing_else_can_be_meant() {
        let topic = |id: &str, name: &str| Topic {
            target: NoteTarget::Event(id.into()),
            name: name.into(),
        };
        let topics = [
            topic("1", "Spring mixer"),
            topic("2", "Career fair"),
            topic("3", "Spring picnic"),
            topic("4", "Picnic"),
            topic("5", "Hack night"),
            topic("6", "Hack Night"),
        ];
        let find = |name: &str, about: Option<&Topic>| {
            choose(name, about, &topics).map(|topic| match topic.target {
                NoteTarget::Event(id) | NoteTarget::Project(id) => id,
            })
        };
        let is = |id: &str| Some(id.to_owned());
        assert_eq!(find("the Mixer", None), is("1"));
        assert_eq!(find("career-fair event", None), is("2"));
        assert_eq!(find("picnic", None), is("4"), "its whole name");
        for unclear in ["spring", "hack night", "gala", "mix", "", "the event", "mixer picnic"] {
            assert_eq!(find(unclear, None), None, "{unclear}");
        }
        assert_eq!(find("spring", Some(&topics[2])), is("3"));
        assert_eq!(find("the event", Some(&topics[2])), is("3"));
        assert_eq!(find("mixer", Some(&topics[2])), is("1"));
    }
}
