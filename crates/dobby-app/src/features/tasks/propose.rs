//! Adding tasks and offering them, with the checks that keep Dobby from being used to write to people.

use super::{ACCESS, offers, rules, text, today};
use crate::App;
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::{MeetingId, MessageId, TaskId, UserId},
    output::Message,
    ports::{
        dashboard::{EventQuery, EventStatus, Reader},
        discord::ChannelPlace,
    },
};
use dobby_store::{
    messages::Fingerprint,
    tasks::{NewTask, TaskEvent, TaskKey},
};
use jiff::{Timestamp, ToSpan, civil::Date};

/// The tasks found in the notes of one meeting.
#[derive(Clone, Debug)]
pub struct MeetingTasks {
    pub meeting: MeetingId,
    /// They propose the tasks, and the people asked see that.
    pub organizer: UserId,
    /// The meeting's channel, for a thread with its parent. `None` if it was recorded in person: its
    /// tasks are never in the digest.
    pub place: Option<ChannelPlace>,
    /// If Dobby remembers that channel: since when, read before the messages were. Its tasks are
    /// refused if it was turned off meanwhile.
    pub remembered_since: Option<Timestamp>,
    pub tasks: Vec<NotedTask>,
}

#[derive(Clone, Debug)]
pub struct NotedTask {
    pub title: Sensitive,
    /// `None` unless it is certain, see [`match_name`](super::match_name).
    pub owner: Option<UserId>,
    /// `None` unless someone said it.
    pub due: Option<Date>,
    pub event: Option<TaskEvent>,
    /// The messages it came from, each with its [`Fingerprint`] when it was read. Empty for a recorded
    /// meeting.
    pub sources: Vec<(MessageId, Fingerprint)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Offered(TaskId),
    /// By an earlier call for the same meeting.
    AlreadyOffered,
    /// Nothing was stored. Ask the organizer who it is for.
    NeedsOwner,
    /// Nothing was stored. Tell the organizer why.
    Refused(&'static str),
}

/// Offers each task to its owner, for whom it counts only once they accept. The outcomes are in the
/// order of the tasks. After an error, call it again with the same tasks: none is offered twice.
pub async fn propose_from_notes(app: &App, found: MeetingTasks) -> Result<Vec<Outcome>> {
    let has_sources = found.tasks.iter().any(|task| !task.sources.is_empty());
    let is_whole = match found.place {
        Some(place) => is_whole(app, place).await?,
        None => !has_sources,
    };
    if !is_whole {
        // Otherwise the sources could not be found when their channel is deleted or forgotten.
        return Err(Error::new(ErrorKind::InvalidInput, "proposing tasks: where are they from?"));
    }
    let today = today(app).await?;
    let mut outcomes = Vec::with_capacity(found.tasks.len());
    for noted in found.tasks {
        let Some(owner) = noted.owner else {
            outcomes.push(Outcome::NeedsOwner);
            continue;
        };
        let checked = rules::title(noted.title.expose()).and_then(|title| {
            noted.due.map_or(Ok(()), |due| rules::check_due(due, today)).map(|()| title)
        });
        let added = match checked {
            Ok(title) => {
                let task = NewTask {
                    title,
                    by: found.organizer,
                    owner,
                    due: noted.due,
                    event: noted.event,
                    place: found.place,
                    meeting: Some(found.meeting),
                    sources: noted.sources,
                    remembered_since: found.remembered_since,
                };
                add(app, task).await
            }
            Err(error) => Err(error),
        };
        outcomes.push(match added {
            Ok(Some(key)) => Outcome::Offered(key.id),
            Ok(None) => Outcome::AlreadyOffered,
            Err(error) if !error.kind().may_pass() => Outcome::Refused(error.user_text()),
            Err(error) => return Err(error),
        });
    }
    Ok(outcomes)
}

/// Whether the place is a channel of the server, or a thread that names one.
pub(super) async fn is_whole(app: &App, place: ChannelPlace) -> Result<bool> {
    let channels = app.services.discord.channels().await?;
    let channel = place.parent.unwrap_or(place.id);
    Ok(channels.iter().any(|known| known.id == channel))
}

/// Adds the task, and plans the DM if it is for someone else.
pub(super) async fn add(app: &App, mut task: NewTask) -> Result<Option<TaskKey>> {
    if let Some(event) = &mut task.event {
        event.title = rules::event_title(event.title.expose())?;
    }
    let (by, owner) = (task.by, task.owner);
    if by != owner || task.meeting.is_some() {
        check_recipient(app, owner).await?;
    }
    let offered = by != owner || task.meeting.is_some();
    let key = app.services.store.tasks().add(task, today(app).await?, app.now()).await?;
    // Also for a known one: the call that added it may have ended before this.
    if offered {
        offers::plan(app, owner).await?;
    }
    Ok(key)
}

pub(super) async fn hand_over(
    app: &App,
    key: TaskKey,
    owner: UserId,
    to: UserId,
) -> Result<Message> {
    if owner != to {
        check_recipient(app, to).await?;
    }
    let task = app.services.store.tasks().hand_over(key, owner, to, app.now()).await?;
    offers::plan(app, to).await?;
    text::handed_over(app, &task, to).await
}

/// Only people who may use tasks get them, so nobody can send anyone else a DM through Dobby.
async fn check_recipient(app: &App, person: UserId) -> Result<()> {
    if app.access_level(person, None).await? >= ACCESS {
        return Ok(());
    }
    Err(Error::new(ErrorKind::NotAllowed, "offering a task")
        .told("Only officers can have tasks. Choose someone else."))
}

/// The upcoming event with exactly this title, or a question to the person who asked.
pub(super) async fn find_event(
    app: &App,
    officer: UserId,
    name: &str,
    today: Date,
) -> Result<Result<TaskEvent, Message>> {
    let until = today.saturating_add(1.year());
    let query = EventQuery { from: Some(today), to: Some(until), ..EventQuery::default() };
    let mut events = app.services.dashboard.events(Reader::Officer(officer), &query).await?;
    events.retain(|event| event.status != EventStatus::Cancelled);
    // The soonest first.
    events.reverse();
    let wanted = rules::normal(name);
    let titles = events.iter().map(|event| (event, rules::normal(event.name.expose())));
    let titles: Vec<_> = titles.collect();
    let exact: Vec<_> = titles.iter().filter(|(_, title)| *title == wanted).collect();
    if let [(event, _)] = exact.as_slice() {
        return Ok(Ok(TaskEvent { id: event.id.clone(), title: event.name.clone() }));
    }
    if exact.len() > 1 {
        return Ok(Err(Message::new(
            "Several upcoming events have that title, so nothing was saved. Leave the event out.",
        )));
    }
    let close = titles.iter().filter(|(_, title)| !wanted.is_empty() && title.contains(&wanted));
    let close: Vec<_> = close
        .take(5)
        .map(|(event, _)| format!("\n- {}", text::plain(event.name.expose())))
        .collect();
    Ok(Err(Message::new(if close.is_empty() {
        "Dobby found no upcoming event with that title, so nothing was saved.".to_owned()
    } else {
        format!("Which event? Nothing was saved. Use its full title:{}", close.concat())
    })))
}
