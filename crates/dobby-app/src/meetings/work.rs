//! Filing the notes of ended meetings as drafts on the dashboard, one after the other, and trying again for a
//! day.

use super::{
    about::Topic,
    deliver::{self, Delivery, Draft, Progress},
};
use crate::{
    App, agent, app::ACCESS_POLICY, features::tasks::may_be_told, jobs::JobHandler,
    memory::is_model_away,
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    ids::{MeetingId, UserId},
    output::{LinkPolicy, Message},
    ports::{
        dashboard::{
            Filing, NewMeetingNote, NoteAnswer, NoteEnd, NoteState, NoteTarget, Recording,
        },
        discord::{ChannelPlace, Destination, MessageRef},
    },
};
use dobby_store::{
    ClaimedJob, NewJob,
    meetings::{DraftRequest, Meeting},
};
use jiff::{SignedDuration, Timestamp};
use reqwest::Url;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// Right after a meeting, and to go on.
pub const JOB: &str = "meeting_notes";
/// For what a run could not do, also after a restart.
pub const HOURLY: &str = "meeting_notes_hourly";
/// Then Dobby gives up.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(24);
/// The model's endpoint may need ten minutes to wake up, so the first tries are close together.
pub(super) const WAKING: SignedDuration = SignedDuration::from_hours(1);
pub(super) const TRY_AGAIN: SignedDuration = SignedDuration::from_mins(5);
/// So soon after a meeting, a run that took too long goes on after a minute: with nobody asking, the endpoint
/// would go back to sleep before the next try.
pub(super) const COLD_START: SignedDuration = SignedDuration::from_mins(20);
pub(super) const GO_ON: SignedDuration = SignedDuration::from_mins(1);
/// How often the notes of one meeting may fail on their own before Dobby gives up.
pub(super) const MAX_FAILURES: u32 = 3;
/// A run stops itself after this long. At five minutes its runner would.
pub(super) const LONGEST_RUN: Duration = Duration::from_secs(270);
/// No other request begins after this long, so that the last one has time.
pub(super) const LAST_START: Duration = Duration::from_secs(2 * 60);

/// Of a draft's title.
const MAX_TITLE_CHARS: usize = 200;

pub(super) const READY: &str = "**Your draft is ready.** Only you see it. Check the notes of your meeting, then share them on the \
                     officer dashboard.";
pub(super) const NOTHING: &str = "**Your draft is ready, but it is empty.** Dobby found nothing to note in your meeting: nothing was \
                       decided, changed or taken on.";
pub(super) const WAITS: &str = "Dobby can't put the notes of your meeting on the officer dashboard yet, and tries again for a day.";
const GIVEN_UP: &str = "Dobby couldn't make the notes of your meeting. The messages are still in the channel where it was.";
/// For the channel, without who or why.
const NO_NOTES: &str = "There are no notes of the meeting that was held here.";
const DELETED: &str =
    "The channel of your meeting was deleted before Dobby had made the notes, so there are none.";
/// The dashboard shows it to the officer.
const FAILED: &str = "Dobby couldn't write the notes.";
const CHANNEL_GONE: &str = "The channel was deleted before Dobby had written the notes.";
/// How often the dashboard hears that Dobby is still at it. Otherwise it shows the draft as failed after 28
/// hours.
pub(super) const SAY_AGAIN: SignedDuration = SignedDuration::from_hours(1);
/// Then the dashboard has said so by itself.
pub(super) const LONGEST_ABANDONED: SignedDuration = SignedDuration::from_hours(72);

/// Handles [`JOB`] and [`HOURLY`]; a clone shares what it knows.
#[derive(Clone, Default)]
pub struct WriteNotes(Arc<Mutex<HashMap<MeetingId, Arc<tokio::sync::Mutex<Work>>>>>);

/// Of one meeting. Only in memory, like all that people said.
#[derive(Default)]
struct Work {
    progress: Progress,
    failures: u32,
    /// When the dashboard last heard that Dobby is at it.
    said_at: Option<Timestamp>,
}

/// What comes next for a meeting that isn't done.
enum Next {
    Done,
    InAMinute,
    InAnHour,
}

impl WriteNotes {
    fn known(&self) -> MutexGuard<'_, HashMap<MeetingId, Arc<tokio::sync::Mutex<Work>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nothing of the meeting is kept when it is done, however it ended.
    async fn write_one(&self, app: &App, meeting: &Meeting, started: Instant) -> Result<Next> {
        let work = Arc::clone(self.known().entry(meeting.id).or_default());
        let mut own = work.lock().await;
        let next = write(app, meeting, &mut own, started).await?;
        if matches!(next, Next::Done) {
            self.known().remove(&meeting.id);
        }
        Ok(next)
    }
}

async fn write(app: &App, meeting: &Meeting, work: &mut Work, started: Instant) -> Result<Next> {
    let ended_at = meeting.ended_at.unwrap_or(meeting.ends_at);
    let Some(place) = meeting.place else { return Ok(Next::Done) };
    if app.now().duration_since(ended_at) >= LONGEST_WAIT {
        return give_up(app, meeting).await;
    }
    let failed = match may_have_notes(app, meeting, place).await {
        Ok(May::Yes) => match steps(app, meeting, place, work, started).await {
            Ok(next) => return Ok(next),
            Err(error) => error,
        },
        Ok(no) => return refuse(app, meeting, place, no).await,
        // Nobody knows, so nothing is read or sent.
        Err(error) => {
            tracing::warn!(meeting = %meeting.id, %error, "nobody can tell who may have a meeting's notes");
            return Ok(Next::InAnHour);
        }
    };
    // It may have failed because that changed meanwhile.
    if let Ok(no @ (May::NotHere | May::NotTheirs)) = may_have_notes(app, meeting, place).await {
        return refuse(app, meeting, place, no).await;
    }
    tracing::warn!(meeting = %meeting.id, error = %failed, "a meeting's notes have to wait");
    let kind = failed.kind();
    if matches!(kind, ErrorKind::NotFound | ErrorKind::NotAllowed) {
        // Perhaps someone changes that within the day.
        return Ok(Next::InAnHour);
    }
    // A limit that is reached, or a service that is away, says nothing about this meeting.
    let may_pass = is_model_away(kind) || kind.may_pass();
    if agent::is_unusable(&failed) || !may_pass {
        work.failures += 1;
        if work.failures >= MAX_FAILURES {
            return give_up(app, meeting).await;
        }
    }
    Ok(Next::InAnHour)
}

/// Whether a meeting may get notes now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum May {
    Yes,
    /// Messages from people outside of the club arrive there. An admin can choose that at any time.
    NotHere,
    /// Whoever started it is no officer any more, or can't read the place. The notes would show them more than
    /// Discord does.
    NotTheirs,
}

/// Asked before the first request to the model, and again right before the notes are filed. An error if nobody
/// can tell.
pub async fn may_have_notes(app: &App, meeting: &Meeting, place: ChannelPlace) -> Result<May> {
    if !may_be_told(app, place).await? {
        return Ok(May::NotHere);
    }
    if app.access_level(meeting.organizer, None).await? < AccessLevel::Officer {
        return Ok(May::NotTheirs);
    }
    let discord = &app.services.discord;
    if discord.visible_channels(meeting.organizer, &[place]).await?.contains(place.id) {
        return Ok(May::Yes);
    }
    // The same if Dobby itself can't see it, and that says nothing about them. Then this fails.
    if let Some(message) = meeting.first_message {
        discord.message(MessageRef { channel: place.id, message }).await?;
    }
    Ok(May::NotTheirs)
}

async fn refuse(app: &App, meeting: &Meeting, place: ChannelPlace, why: May) -> Result<Next> {
    if why == May::NotHere {
        return give_up(app, meeting).await;
    }
    if end_without(app, meeting).await? {
        let to = Destination::Channel(place.id);
        if let Err(error) = app.services.discord.send(to, &Message::new(NO_NOTES)).await {
            tracing::warn!(%error, "a channel wasn't told that there are no notes");
        }
    }
    Ok(Next::Done)
}

/// First the draft, so that nothing is written for a dashboard that can't take it, then its notes.
async fn steps(
    app: &App,
    meeting: &Meeting,
    place: ChannelPlace,
    work: &mut Work,
    started: Instant,
) -> Result<Next> {
    let id = match &meeting.draft {
        Some(id) => id.clone(),
        None => match make_draft(app, meeting, place).await {
            Ok(Some(id)) => {
                work.said_at = Some(app.now());
                id
            }
            Ok(None) => return finish(app, meeting, false).await,
            Err(error) => return Err(waits(app, meeting, error).await),
        },
    };
    if work.said_at.is_none_or(|said_at| app.now().duration_since(said_at) >= SAY_AGAIN) {
        match say_state(app, meeting.organizer, &id, Recording::Processing, None).await {
            Ok(NoteAnswer::Over(NoteEnd::Done) | NoteAnswer::Now(_)) => {
                work.said_at = Some(app.now())
            }
            Ok(NoteAnswer::Over(_)) => return finish(app, meeting, false).await,
            Err(error) => {
                tracing::warn!(%error, "the dashboard doesn't know that notes are coming")
            }
        }
    }
    let about = meeting.target.clone().map(|target| Topic { target, name: meeting.title.clone() });
    let give_up_at = meeting.ended_at.unwrap_or(meeting.ends_at) + LONGEST_WAIT;
    // The dashboard knows the times already.
    let (starts_at, ends_at) = (None, None);
    let draft = Draft { officer: meeting.organizer, id, about, starts_at, ends_at, give_up_at };
    let until = started + LAST_START;
    match deliver::deliver(app, &draft, meeting, &mut work.progress, until).await {
        Ok(Delivery::Filed { url, has_notes }) => {
            let next = finish(app, meeting, true).await?;
            let message = Message::new(if has_notes { READY } else { NOTHING });
            tell(app, meeting.organizer, with_link(message, &url)).await;
            Ok(next)
        }
        // Whoever changed, shared or deleted it knows that.
        Ok(Delivery::Over(_)) => finish(app, meeting, false).await,
        Ok(Delivery::GoOn) => Ok(Next::InAMinute),
        Ok(Delivery::Wait) => Ok(Next::InAnHour),
        Err(error) if work.progress.is_written() => Err(waits(app, meeting, error).await),
        Err(error) => Err(error),
    }
}

pub(super) async fn say_state(
    app: &App,
    officer: UserId,
    draft: &str,
    recording: Recording,
    reason: Option<&'static str>,
) -> Result<NoteAnswer> {
    let key = deliver::key()?;
    let state = NoteState { recording, reason };
    app.services.dashboard.set_note_state(Filing::new(officer, &key), draft, &state).await
}

/// Nothing is kept for a draft that nobody wants notes for.
async fn finish(app: &App, meeting: &Meeting, has_notes: bool) -> Result<Next> {
    if let Some(draft) = &meeting.draft {
        app.services.store.meetings().delete_notes(draft).await?;
    }
    app.services.store.meetings().finish(meeting.id, has_notes).await?;
    Ok(Next::Done)
}

/// Makes the draft that the notes will be in, and gives its ID. `None` if it is gone already.
async fn make_draft(app: &App, meeting: &Meeting, place: ChannelPlace) -> Result<Option<String>> {
    let meetings = app.services.store.meetings();
    let request = match &meeting.request {
        Some(request) if request.restricted => request.clone(),
        known => {
            // Also when it was asked for before: somebody may not be able to read there any more.
            let restricted = match can_all_officers_read(app, place).await {
                Ok(can_all) => !can_all,
                // The draft may be there already, so a new key could make a second one.
                Err(error) if known.is_some() => return Err(error),
                Err(error) => {
                    tracing::warn!(%error, "nobody can tell who reads a meeting's channel");
                    true
                }
            };
            match known {
                Some(request) if !restricted => request.clone(),
                _ => {
                    let request = DraftRequest { key: deliver::key()?, restricted };
                    // First, so that asking again is the same request.
                    meetings.draft_requested(meeting.id, request.clone()).await?;
                    request
                }
            }
        }
    };
    let event_id = match &meeting.target {
        Some(NoteTarget::Event(id)) => Some(id.clone()),
        _ => None,
    };
    let new = NewMeetingNote {
        title: title(meeting),
        starts_at: meeting.started_at,
        ends_at: Some(meeting.ended_at.unwrap_or(meeting.ends_at)),
        recording: Recording::Processing,
        restricted: request.restricted,
        // They come with the notes, when it is known who wrote something.
        attendee_ids: vec![],
        event_id,
    };
    let by = Filing::new(meeting.organizer, &request.key);
    match app.services.dashboard.new_meeting_note(by, &new).await? {
        NoteAnswer::Now(note) => {
            meetings.draft_made(meeting.id, note.id.clone()).await?;
            Ok(Some(note.id))
        }
        NoteAnswer::Over(_) => Ok(None),
    }
}

fn title(meeting: &Meeting) -> String {
    let name = meeting.title.expose().split_whitespace().collect::<Vec<_>>().join(" ");
    if meeting.target.is_none() || name.is_empty() {
        return "Meeting in Discord".into();
    }
    name.chars().take(MAX_TITLE_CHARS).collect()
}

/// Only if that is certain: every role that makes an officer is enough to read there, and every officer whom
/// Dobby knows on Discord can. Never for a private thread. Officers without a linked account don't count,
/// or every meeting would be restricted.
async fn can_all_officers_read(app: &App, place: ChannelPlace) -> Result<bool> {
    let discord = &app.services.discord;
    let policy = app.services.store.settings().get(&ACCESS_POLICY).await?.unwrap_or_default();
    if !discord.roles_can_read(place.id, &policy.officers()).await? {
        return Ok(false);
    }
    for officer in app.services.dashboard.officers().await? {
        if let Some(person) = officer.discord_id.filter(|_| officer.active)
            && !discord.visible_channels(person, &[place]).await?.contains(place.id)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Says once that the dashboard is in the way, also after a restart. Never in the channel.
async fn waits(app: &App, meeting: &Meeting, error: Error) -> Error {
    match app.services.store.meetings().hears_of_wait(meeting.id).await {
        Ok(true) => {
            let message = Message::new(WAITS).then(" ").then(error.user_text());
            tell(app, meeting.organizer, message).await;
        }
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "an officer isn't told that a meeting's notes wait"),
    }
    error
}

async fn give_up(app: &App, meeting: &Meeting) -> Result<Next> {
    if end_without(app, meeting).await? {
        tell(app, meeting.organizer, Message::new(GIVEN_UP)).await;
    }
    Ok(Next::Done)
}

/// Nothing is kept. False if it had ended before.
async fn end_without(app: &App, meeting: &Meeting) -> Result<bool> {
    let meetings = app.services.store.meetings();
    if let Some(draft) = &meeting.draft {
        meetings.delete_notes(draft).await?;
    }
    let has_ended = meetings.give_up(meeting.id).await?;
    if has_ended {
        tracing::warn!(meeting = %meeting.id, "giving up on a meeting's notes");
    }
    Ok(has_ended)
}

/// Tells whose channel was deleted before the dashboard had a draft that could say so.
async fn say_deleted(app: &App) -> Result<()> {
    let meetings = app.services.store.meetings();
    for (meeting, organizer) in meetings.must_hear().await? {
        meetings.heard(meeting).await?;
        tell(app, organizer, Message::new(DELETED)).await;
    }
    Ok(())
}

/// Tells the dashboard which drafts get no notes, each until it knows.
async fn say_abandoned(app: &App) -> Result<()> {
    let meetings = app.services.store.meetings();
    for draft in meetings.abandoned().await? {
        let reason = if draft.was_deleted { CHANNEL_GONE } else { FAILED };
        let (officer, state) = (draft.organizer, Recording::Failed);
        let said = say_state(app, officer, &draft.draft, state, Some(reason)).await;
        let is_old = app.now().duration_since(draft.ended_at) >= LONGEST_ABANDONED;
        match said {
            Err(error) if !is_old => {
                tracing::warn!(%error, "the dashboard doesn't know that a meeting has no notes");
            }
            _ => meetings.forget_draft(draft.meeting).await?,
        }
    }
    Ok(())
}

/// Someone who takes no DMs still finds the draft on the dashboard.
pub(super) async fn tell(app: &App, person: UserId, message: Message) {
    if let Err(error) = app.services.discord.send(Destination::Person(person), &message).await {
        tracing::warn!(%error, "an officer wasn't told about the notes of a meeting");
    }
}

pub(super) fn with_link(message: Message, url: &str) -> Message {
    let host = Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned));
    match LinkPolicy::new(host).link("Open the draft", url) {
        Ok(link) => message.link(link),
        Err(error) => {
            tracing::warn!(%error, "the link to a draft can't be used");
            message
        }
    }
}

#[async_trait]
impl JobHandler for WriteNotes {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let started = Instant::now();
        // First: whatever goes wrong with a meeting must not keep them longer.
        app.services.store.meetings().delete_expired_notes(app.now()).await?;
        let waiting = app.services.store.meetings().without_notes().await?;
        self.known().retain(|id, _| waiting.iter().any(|meeting| meeting.id == *id));
        let one = |meeting: Meeting| async move { self.write_one(app, &meeting, started).await };
        let (next_run, failure) = in_turn(waiting, started, || app.now(), one).await;
        // Before anything that waits for others: this run may not have much time left.
        if let Some(at) = next_run {
            plan(app, at).await?;
        }
        say_deleted(app).await?;
        say_abandoned(app).await?;
        failure.map_or(Ok(()), Err)
    }
}

/// Gives each meeting its turn, also after one that failed. When to run again, and the last failure.
async fn in_turn<F>(
    waiting: Vec<Meeting>,
    started: Instant,
    now: impl Fn() -> Timestamp,
    one: impl Fn(Meeting) -> F,
) -> (Option<Timestamp>, Option<Error>)
where
    F: Future<Output = Result<Next>>,
{
    let (mut next_run, mut failure): (Option<Timestamp>, _) = (None, None);
    for meeting in waiting {
        let (id, ended_at) = (meeting.id, meeting.ended_at.unwrap_or(meeting.ends_at));
        let left = LONGEST_RUN.saturating_sub(started.elapsed());
        let next = match tokio::time::timeout(left, one(meeting)).await {
            Ok(Ok(next)) => next,
            Ok(Err(error)) => {
                tracing::warn!(meeting = %id, %error, "a meeting's notes failed");
                failure = Some(error);
                Next::InAnHour
            }
            Err(_) => {
                tracing::warn!(meeting = %id, "writing a meeting's notes took too long");
                let is_soon = now().duration_since(ended_at) < COLD_START;
                if is_soon { Next::InAMinute } else { Next::InAnHour }
            }
        };
        let now = now();
        let passed = now.duration_since(ended_at);
        let left = LONGEST_WAIT - passed;
        let wait = match next {
            Next::Done => continue,
            Next::InAMinute => GO_ON,
            Next::InAnHour if passed < WAKING => TRY_AGAIN,
            // Nothing is kept longer than that.
            Next::InAnHour if left < SignedDuration::from_hours(1) => left,
            Next::InAnHour => continue,
        };
        let at = now + wait;
        next_run = Some(next_run.map_or(at, |known| known.min(at)));
    }
    (next_run, failure)
}

/// At most one such run waits.
pub async fn plan(app: &App, at: Timestamp) -> Result<()> {
    let run = NewJob {
        name: JOB,
        key: JOB.to_owned(),
        occurrence: at,
        run_at: at,
        payload: Value::Null,
        max_attempts: 1,
    };
    app.services.store.jobs().add_unless_waiting(vec![run]).await
}

#[cfg(test)]
mod tests;
