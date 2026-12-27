//! Tasks: `/task`, offering one to someone, and answering. A task counts only once its owner accepted
//! it, and that is also what allows reminders about it, see [`reminders`](super::reminders).
//!
//! The meetings lane proposes what it found in notes with [`propose_from_notes`].

mod buttons;
mod offers;
mod propose;
mod rules;
pub(super) mod text;

pub use propose::{MeetingTasks, NotedTask, Outcome, propose_from_notes};
pub(super) use rules::read_date;
pub use rules::{NameMatch, match_name};
pub(crate) use text::plain;

use crate::{
    App, Caller, Feature, HelpEntry,
    command::{ButtonSpec, CommandCall, CommandHandler, CommandSpec},
    feature::EventListener,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    access::AccessLevel,
    ids::{TaskId, UserId},
    output::{Message, Visibility},
    ports::discord::{ChannelPlace, DiscordEvent},
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, tasks::NewTask};
use jiff::civil::{Date, time};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::id::{Id, marker::UserMarker};

/// Who can have tasks. Nobody else gets a DM about one.
pub(super) const ACCESS: AccessLevel = AccessLevel::Officer;
/// Who can delete the task of someone who is no officer any more.
const ADMIN: AccessLevel = AccessLevel::Leadership;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Tasks)]
}

struct Tasks;

impl Feature for Tasks {
    fn name(&self) -> &'static str {
        "tasks"
    }

    fn help(&self) -> Vec<HelpEntry> {
        let entry = |usage, description| HelpEntry { usage, description, access: ACCESS };
        vec![
            entry(
                "/task new title due [owner] [event]",
                "Take on a task, or propose one to someone",
            ),
            entry("/task list", "Your tasks, and those you proposed"),
            entry("/task reassign number owner", "Offer your task to someone else"),
            entry("/task remove number", "Delete a task"),
            entry("/task reminders on", "Turn Dobby's DMs about your tasks on or off"),
        ]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::new::<TaskCommand>(ACCESS, Visibility::Private, Handler)]
    }

    fn buttons(&self) -> Option<ButtonSpec> {
        Some(ButtonSpec { access: ACCESS, handler: Box::new(buttons::Buttons) })
    }

    fn jobs(&self) -> Vec<JobSpec> {
        let send = JobSpec {
            name: offers::JOB,
            when: When::OnDemand,
            missed: MissedRun::RunOnce,
            // Safe to repeat: each offer is claimed before it is sent.
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(offers::SendOffers),
        };
        let tidy = JobSpec {
            name: "task_tidy",
            when: When::Every(Schedule::Day { zone: "UTC".into(), time: time(12, 0, 0, 0) }),
            missed: MissedRun::RunOnce,
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(Tidy),
        };
        vec![send, tidy]
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Sources))
    }
}

/// Tasks with an owner and a due date
#[derive(CommandModel, CreateCommand)]
#[command(name = "task", desc = "Tasks with an owner and a due date")]
enum TaskCommand {
    #[command(name = "new")]
    New(New),
    #[command(name = "list")]
    List(List),
    #[command(name = "reassign")]
    Reassign(Reassign),
    #[command(name = "remove")]
    Remove(Remove),
    #[command(name = "reminders")]
    Reminders(Reminders),
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "new", desc = "Take on a task, or propose one to someone")]
struct New {
    /// What has to be done, in a few words
    #[command(max_length = 80)]
    title: String,
    /// For example 2027-01-15, Jan 15, Friday or tomorrow
    due: String,
    /// Who should do it. Leave it out for yourself
    owner: Option<Id<UserMarker>>,
    /// Title of the event it is for, as on the dashboard
    event: Option<String>,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "list", desc = "Your tasks, and those you proposed")]
struct List;

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "reassign",
    desc = "Offer your task to someone else. It stays yours until they accept"
)]
struct Reassign {
    /// The task's number in /task list
    #[command(min_value = 1)]
    number: i64,
    /// Who should take it over
    owner: Id<UserMarker>,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "remove", desc = "Delete a task")]
struct Remove {
    /// The task's number in /task list
    #[command(min_value = 1)]
    number: i64,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "reminders", desc = "Turn Dobby's DMs about your tasks on or off")]
struct Reminders {
    /// Whether Dobby may send you DMs about your tasks
    on: bool,
}

struct Handler;

#[async_trait]
impl CommandHandler for Handler {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let (me, tasks) = (caller.user, app.services.store.tasks());
        match call.options()? {
            TaskCommand::New(new) => create(app, me, place(app, &caller).await, new).await,
            TaskCommand::List(List) => {
                let list = text::overview(app, me, Message::default()).await?;
                Ok(if caller.level >= ADMIN {
                    list.then(text::left_behind(app).await?)
                } else {
                    list
                })
            }
            TaskCommand::Reassign(Reassign { number, owner }) => {
                let task = tasks.own(TaskId::new(number), me).await?;
                propose::hand_over(app, task.key, me, UserId::new(owner.get())).await
            }
            TaskCommand::Remove(Remove { number }) => {
                let title = remove(app, &caller, TaskId::new(number)).await?;
                let title = text::plain(title.expose());
                Ok(Message::new(format!("Task #{number} **{title}** is deleted.")))
            }
            TaskCommand::Reminders(Reminders { on }) => {
                tasks.mute(me, !on, app.now()).await?;
                text::reminders_set(app, me, on).await
            }
        }
    }
}

async fn remove(app: &App, caller: &Caller, id: TaskId) -> Result<Sensitive> {
    let tasks = app.services.store.tasks();
    let refused = match tasks.remove(id, caller.user, app.now()).await {
        Err(error) if error.kind() == ErrorKind::NotFound && caller.level >= ADMIN => error,
        done => return done,
    };
    match tasks.owner(id).await? {
        Some(owner) if app.access_level(owner, None).await? < ACCESS => {
            tasks.remove_left(id, owner, caller.user, app.now()).await
        }
        _ => Err(refused),
    }
}

/// The channel or thread it is made in, by which the digest judges who may read of it. Without one,
/// as in a DM, in the Instagram DM relay or in a thread whose channel Discord didn't say, it is in no
/// digest.
async fn place(app: &App, caller: &Caller) -> Option<ChannelPlace> {
    caller.guild?;
    let place = ChannelPlace { id: caller.channel, parent: caller.parent };
    match may_be_told(app, place).await {
        Ok(is_whole) => is_whole.then_some(place),
        Err(error) => {
            tracing::warn!(%error, "a task is kept out of the digest: its channel is not known");
            None
        }
    }
}

/// The Instagram DM relay is about people outside the club, so what comes from it or its threads
/// stays there. No also for a place that Dobby can't tell, such as a thread of an unknown channel.
pub(crate) async fn may_be_told(app: &App, place: ChannelPlace) -> Result<bool> {
    let relay = app.dm_relay().await?;
    if relay.is_some() && [Some(place.id), place.parent].contains(&relay) {
        return Ok(false);
    }
    propose::is_whole(app, place).await
}

async fn create(app: &App, me: UserId, place: Option<ChannelPlace>, new: New) -> Result<Message> {
    let today = today(app).await?;
    let title = rules::title(&new.title)?;
    let due = rules::due(&new.due, today)?;
    let event = match &new.event {
        None => None,
        Some(name) => match propose::find_event(app, me, name, today).await? {
            Ok(event) => Some(event),
            Err(question) => return Ok(question),
        },
    };
    let owner = new.owner.map_or(me, |id| UserId::new(id.get()));
    let (by, meeting, sources) = (me, None, vec![]);
    let (due, remembered_since) = (Some(due), None);
    let task = NewTask { title, by, owner, due, event, place, meeting, sources, remembered_since };
    propose::add(app, task).await?;
    let list = app.services.store.tasks().list(me, app.now()).await?;
    let made = if owner == me { list.own } else { list.proposed };
    let made = made.into_iter().max_by_key(|task| task.key.id);
    let made = made.ok_or(Error::new(ErrorKind::NotFound, "showing a new task"))?;
    text::added(app, &made, today).await
}

/// The day it is for the club.
pub(super) async fn today(app: &App) -> Result<Date> {
    Ok(app.now().to_zoned_datetime(app.time_zone().await?).date())
}

struct Tidy;

#[async_trait]
impl JobHandler for Tidy {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        app.services.store.tasks().tidy(app.now()).await
    }
}

/// Follows the messages that tasks came from.
struct Sources;

#[async_trait]
impl EventListener for Sources {
    async fn hear(&self, app: &App, event: &DiscordEvent) -> Result<()> {
        let tasks = app.services.store.tasks();
        match event {
            // Without a time, Discord only added a preview of a link.
            DiscordEvent::Edited(message) if message.edited_at.is_some() => {
                tasks.sources_changed(vec![message.at.message]).await
            }
            DiscordEvent::Deleted { messages, .. } => tasks.sources_changed(messages.clone()).await,
            DiscordEvent::ChannelDeleted { channel } => tasks.channel_deleted(*channel).await,
            _ => Ok(()),
        }
    }
}
