//! Noting a meeting that is held in writing. What people write is not stored: Dobby keeps where the meeting
//! began and ended, and reads what stands between in Discord. So an edit or a deletion before the end counts,
//! and a restart loses nothing.
//!
//! The notes go to the dashboard as a draft of whoever started it, never to the channel. [`deliver()`] makes and
//! files them for any meeting, so that a recording can use it too.

mod about;
mod budget;
mod deliver;
mod filing;
mod notes;
mod proof;
pub mod recording;
pub mod transcriber;
mod transcript;
mod work;

pub use about::Topic;
pub use deliver::{Delivery, Draft, Progress, Source, deliver, deliver_unsent};
pub use transcript::{Gap, Missing, Piece, Transcript};

use crate::{
    App, Caller, Feature, HelpEntry,
    command::{CommandCall, CommandHandler, CommandSpec},
    feature::EventListener,
    features::tasks::{may_be_told, plain},
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    ids::{ChannelId, MeetingId},
    output::{Message, Visibility},
    ports::discord::{ChannelPlace, Destination, DiscordEvent, MessageRange, MessageRef},
    schedule::{MissedRun, Schedule},
};
use dobby_store::{
    ClaimedJob, NewJob,
    meetings::{Meeting, NewMeeting},
};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use twilight_interactions::command::{CommandModel, CreateCommand};

const ACCESS: AccessLevel = AccessLevel::Officer;
/// Then a forgotten meeting ends by itself.
const LONGEST: SignedDuration = SignedDuration::from_hours(3);
const END: &str = "meeting_end";
const END_TRIES: u32 = 5;

const ENDED: &str = "**Dobby has stopped noting this meeting.** What you write from now on is not part of it. \
                     The notes go to the officer dashboard, as a draft for whoever started it.";
const NOT_STARTED: &str = "This meeting is not being noted: something went wrong at the start.";

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Meetings), Box::new(recording::Recordings)]
}

struct Meetings;

impl Feature for Meetings {
    fn name(&self) -> &'static str {
        "meetings"
    }

    fn help(&self) -> Vec<HelpEntry> {
        let entry = |usage, description| HelpEntry { usage, description, access: ACCESS };
        vec![
            entry("/meeting start [about]", "Note the meeting that you hold in this channel"),
            entry("/meeting stop", "End it"),
        ]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        // Private, because the announcement is a message of its own: its place marks the beginning.
        vec![CommandSpec::new::<MeetingCommand>(ACCESS, Visibility::Private, Handler)]
    }

    fn jobs(&self) -> Vec<JobSpec> {
        let end = JobSpec {
            name: END,
            when: When::OnDemand,
            missed: MissedRun::RunOnce,
            // Safe to repeat: a meeting ends once.
            max_attempts: END_TRIES,
            runner: Runner::Everyday,
            handler: Box::new(EndForgotten),
        };
        let writer = work::WriteNotes::default();
        // The next hourly run does what one could not.
        let write = |name, when| JobSpec {
            name,
            when,
            missed: MissedRun::RunOnce,
            max_attempts: 1,
            runner: Runner::Model,
            handler: Box::new(writer.clone()),
        };
        let hourly = When::Every(Schedule::Minutes { minutes: 60 });
        vec![end, write(work::JOB, When::OnDemand), write(work::HOURLY, hourly)]
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Self))
    }
}

#[async_trait]
impl EventListener for Meetings {
    async fn hear(&self, app: &App, event: &DiscordEvent) -> Result<()> {
        match event {
            DiscordEvent::ChannelDeleted { channel } => {
                app.services.store.meetings().channel_deleted(*channel, app.now()).await?;
                // The dashboard has to hear of a draft that gets no notes, or else whoever started it.
                let meetings = app.services.store.meetings();
                if meetings.abandoned().await?.is_empty() && meetings.must_hear().await?.is_empty()
                {
                    return Ok(());
                }
                work::plan(app, app.now()).await
            }
            _ => Ok(()),
        }
    }
}

/// Notes of a meeting that you hold in this channel
#[derive(CommandModel, CreateCommand)]
#[command(name = "meeting", desc = "Notes of a meeting that you hold in this channel")]
enum MeetingCommand {
    #[command(name = "start")]
    Start(Start),
    #[command(name = "stop")]
    Stop(Stop),
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "start", desc = "Note what is written here from now on. Dobby tells the channel")]
struct Start {
    /// The event or project it is about, as on the dashboard
    #[command(max_length = 200)]
    about: Option<String>,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "stop", desc = "End the meeting that Dobby is noting here")]
struct Stop;

struct Handler;

#[async_trait]
impl CommandHandler for Handler {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        match call.options()? {
            MeetingCommand::Start(Start { about }) => start(app, &caller, about.as_deref()).await,
            MeetingCommand::Stop(Stop) => stop(app, &caller).await,
        }
    }
}

fn refuse(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, "starting a meeting").told(told)
}

async fn start(app: &App, caller: &Caller, about: Option<&str>) -> Result<Message> {
    if caller.guild.is_none() {
        return Err(refuse("Use this in the channel or thread where you meet."));
    }
    let place = ChannelPlace { id: caller.channel, parent: caller.parent };
    if !may_be_told(app, place).await? {
        return Err(refuse(
            "Dobby takes no notes here. Either Instagram messages from people outside the club arrive \
             here, or Dobby can't tell which channel this thread belongs to.",
        ));
    }
    let topic = match about {
        Some(name) => Some(about::find(app, caller.user, name).await?),
        None => None,
    };
    let (started_at, ends_at) = (app.now(), app.now() + LONGEST);
    let (title, target) = match topic {
        Some(topic) => (topic.name, Some(topic.target)),
        None => ("Meeting".into(), None),
    };
    let about = match &target {
        None => String::new(),
        Some(target) => {
            let is_for_officers = app.only_officers_see(caller.channel).await?;
            if is_for_officers || about::is_public(app, caller.user, target).await {
                format!(" about **{}**", plain(title.expose()))
            } else {
                " about an event".into()
            }
        }
    };
    let announcement = announcement(&about, ends_at);
    let (organizer, place) = (caller.user, Some(place));
    let new = NewMeeting { organizer, place, title, target, started_at, ends_at };
    let end = move |id: MeetingId| {
        Some(NewJob {
            name: END,
            key: format!("{END}:{id}"),
            occurrence: ends_at,
            run_at: ends_at,
            payload: json!({"meeting": id}),
            max_attempts: END_TRIES,
        })
    };
    let Some(id) = app.services.store.meetings().open_with(new, end).await? else {
        return Err(refuse("A meeting is being noted here already. /meeting stop ends it."));
    };
    if let Err(error) = announce(app, caller, id, &announcement).await {
        app.services.store.meetings().cancel(id, app.now()).await?;
        return Err(error);
    }
    Ok(Message::new(format!(
        "Dobby is noting this meeting. End it here with `/meeting stop`. Otherwise it ends by itself \
         <t:{}:t>.",
        ends_at.as_second()
    )))
}

/// Says openly that the meeting is noted. Only what is written after this message counts, and nothing older is
/// ever read.
async fn announce(app: &App, caller: &Caller, id: MeetingId, announcement: &Message) -> Result<()> {
    let discord = &app.services.discord;
    let at = match discord.send(Destination::Channel(caller.channel), announcement).await {
        Ok(at) => at,
        Err(error) => {
            // It can be there all the same.
            if !error.kind().had_no_effect() {
                say_not_started(app, caller.channel).await;
            }
            return Err(match error.kind() {
                ErrorKind::NotAllowed => error.told(
                    "Dobby can't write in this channel, so it can't tell people about the notes.",
                ),
                _ => error,
            });
        }
    };
    let began = async {
        // Better now than at the end, when nothing could be read.
        let page = discord.messages(caller.channel, MessageRange::After(at.message)).await;
        page.map_err(|error| match error.kind() {
            ErrorKind::NotAllowed => error.told(
                "Dobby can't read this channel. Someone who manages the server can allow it.",
            ),
            _ => error,
        })?;
        let is_noted = app.services.store.meetings().announced(id, at.message).await?;
        if is_noted {
            Ok(())
        } else {
            Err(refuse("The meeting was ended before it began. Start it again."))
        }
    };
    let began = began.await;
    // The channel must not go on believing it.
    if began.is_err()
        && let Err(error) = discord.edit(at, &Message::new(NOT_STARTED)).await
    {
        tracing::warn!(%error, "a wrong announcement of a meeting stays");
    }
    began
}

/// For a channel that may have been told that a meeting is noted.
async fn say_not_started(app: &App, channel: ChannelId) {
    let to = Destination::Channel(channel);
    if let Err(error) = app.services.discord.send(to, &Message::new(NOT_STARTED)).await {
        tracing::warn!(%error, "a channel may believe that a meeting is noted");
    }
}

fn announcement(about: &str, ends_at: Timestamp) -> Message {
    Message::new(format!(
        "**Dobby is noting this meeting{about}.** That is everything written here from now until an \
         officer uses `/meeting stop`, at the latest until <t:{0}:t> (<t:{0}:R>).\nThe text goes to the \
         club's language model, which writes short notes. Whoever started this checks them on the \
         officer dashboard and can then share them with all officers. If something should not be in them, don't \
         write it here, or delete it before the end.",
        ends_at.as_second()
    ))
}

async fn stop(app: &App, caller: &Caller) -> Result<Message> {
    let nothing = || {
        Error::new(ErrorKind::NotFound, "ending a meeting")
            .told("No meeting is being noted here. Use this where it was started.")
    };
    let meetings = app.services.store.meetings();
    let open = meetings.open_in(caller.channel).await?.ok_or_else(nothing)?;
    let ended = meetings.end(open.id, app.now()).await?.ok_or_else(nothing)?;
    if ended.first_message.is_none() {
        say_not_started(app, caller.channel).await;
        return Ok(Message::new(NOT_STARTED));
    }
    say_ended(app, &ended).await;
    work::plan(app, app.now()).await?;
    let whom = if ended.organizer == caller.user { "you" } else { "whoever started it" };
    Ok(Message::new(format!(
        "The meeting has ended. Dobby writes the notes now and tells {whom} in a DM when the draft is ready. It \
         will be under Meeting Notes on the officer dashboard."
    )))
}

/// Tells the channel. The meeting has ended all the same if this fails.
async fn say_ended(app: &App, meeting: &Meeting) {
    let Some(place) = meeting.place else { return };
    let said = async {
        let to = Destination::Channel(place.id);
        let MessageRef { message, .. } =
            app.services.discord.send(to, &Message::new(ENDED)).await?;
        app.services.store.meetings().end_announced(meeting.id, message).await
    };
    if let Err(error) = said.await {
        tracing::warn!(meeting = %meeting.id, %error, "a channel wasn't told that a meeting ended");
    }
}

/// Ends a meeting that nobody stopped.
struct EndForgotten;

#[async_trait]
impl JobHandler for EndForgotten {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let id: MeetingId = serde_json::from_value(job.payload["meeting"].clone())
            .map_err(|error| Error::internal("reading which meeting to end").caused_by(error))?;
        if let Some(meeting) = app.services.store.meetings().end(id, app.now()).await? {
            match (meeting.first_message, meeting.place) {
                (Some(_), _) => say_ended(app, &meeting).await,
                // Dobby stopped between telling the channel and noting that it did.
                (None, Some(place)) => say_not_started(app, place.id).await,
                (None, None) => {}
            }
        }
        // Also for one that was stopped just before Dobby was.
        work::plan(app, app.now()).await
    }
}
