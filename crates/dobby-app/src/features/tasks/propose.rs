//! Adding tasks and offering them, with the checks that keep Dobby from being used to write to people.

use super::{ACCESS, offers, rules, text, today};
use crate::App;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    output::Message,
    ports::{
        dashboard::{EventQuery, EventStatus, Reader},
        discord::ChannelPlace,
    },
};
use dobby_store::tasks::{NewTask, TaskEvent, TaskKey};
use jiff::{ToSpan, civil::Date};

/// Whether the place is a channel of the server, or a thread that names one.
pub(super) async fn is_whole(app: &App, place: ChannelPlace) -> Result<bool> {
    let channels = app.services.discord.channels().await?;
    let channel = place.parent.unwrap_or(place.id);
    Ok(channels.iter().any(|known| known.id == channel))
}

/// Adds the task, and plans the DM if it is for someone else.
pub(super) async fn add(app: &App, mut task: NewTask) -> Result<()> {
    if let Some(event) = &mut task.event {
        event.title = rules::event_title(event.title.expose())?;
    }
    let (by, owner) = (task.by, task.owner);
    if by != owner {
        check_recipient(app, owner).await?;
    }
    app.services.store.tasks().add(task, today(app).await?, app.now()).await?;
    if by != owner {
        offers::plan(app, owner).await?;
    }
    Ok(())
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
