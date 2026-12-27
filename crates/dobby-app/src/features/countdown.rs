//! What is coming up before an event: `/event`, and one post when something is late.

use crate::{
    App, Feature, HelpEntry,
    command::{CommandCall, CommandHandler, CommandSpec},
    dashboard::{names, new_restore, restore_noted},
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    access::AccessLevel,
    ids::ChannelId,
    output::{Message, Visibility},
    ports::{
        dashboard::{DesignState, Event, EventQuery, EventStatus, EventTime, Reader},
        discord::Destination,
    },
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, Setting};
use jiff::civil::Date;
use std::fmt::Write as _;
use twilight_interactions::command::{CommandModel, CreateCommand};

/// Where Dobby says that something for an event is late. Unset: nowhere.
pub const LATE_EVENT_CHANNEL: Setting<ChannelId> = Setting::new("late_event_channel").logged();

const LATE: &str = "late";
/// Late things are posted at these local hours only.
const HOURS: std::ops::Range<i8> = 9..20;
const MAX_LISTED: usize = 10;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Countdown)]
}

struct Countdown;

#[derive(CommandModel, CreateCommand)]
#[command(name = "event", desc = "See where an event stands: design, purchases, RSVPs and hosts")]
struct EventCommand {
    /// Part of its name. Leave it out to see what is coming up
    name: Option<String>,
}

impl Feature for Countdown {
    fn name(&self) -> &'static str {
        "countdown"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![HelpEntry {
            usage: "/event [name]",
            description: "Where an event stands: design, purchases, RSVPs and hosts",
            access: AccessLevel::Officer,
        }]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        let (access, reply) = (AccessLevel::Officer, Visibility::Private);
        vec![CommandSpec::new::<EventCommand>(access, reply, Countdown)]
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "late_events",
            when: When::Every(Schedule::Minutes { minutes: 30 }),
            missed: MissedRun::RunOnce,
            max_attempts: 1,
            runner: Runner::Everyday,
            handler: Box::new(Countdown),
        }]
    }
}

#[async_trait]
impl CommandHandler for Countdown {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let reader = Reader::Officer(call.caller.user);
        let EventCommand { name } = call.options()?;
        let today = app.now().to_zoned_datetime(app.time_zone().await?).date();
        let search: Option<Sensitive> =
            name.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()).map(Into::into);
        let is_search = search.is_some();
        let mut query = EventQuery { search, ..EventQuery::default() };
        let mut events = app.services.dashboard.events(reader, &query).await?;
        // The soonest first.
        events.reverse();
        if events.is_empty() && is_search {
            query.when = EventTime::All;
            events = app.services.dashboard.events(reader, &query).await?;
        }
        let wanted = query.search.as_ref().map(|name| name.expose().to_lowercase());
        let is_exact = |event: &&Event| Some(event.name.expose().to_lowercase()) == wanted;
        let mut exact = events.iter().filter(is_exact);
        Ok(match (&events[..], exact.next(), exact.next()) {
            ([], ..) if is_search => Message::new("Dobby found no event with that name."),
            ([], ..) => Message::new("Nothing is coming up on the dashboard."),
            ([event], ..) if is_search => details(event, today),
            (_, Some(event), None) => details(event, today),
            _ => list(&events, is_search, today),
        })
    }
}

fn list(events: &[Event], is_search: bool, today: Date) -> Message {
    let title = if is_search { "Which one do you mean?" } else { "**Coming up**" };
    let mut text = title.to_owned();
    for event in events.iter().take(MAX_LISTED) {
        let mark = if late(event, today).is_empty() { "" } else { " · **something is late**" };
        let _ = write!(text, "\n- {} · {}{mark}", event.name.expose(), when(event));
    }
    if events.len() > MAX_LISTED {
        let _ = write!(text, "\n…and {} more.", events.len() - MAX_LISTED);
    }
    text.push_str("\nUse `/event name` for one of them.");
    Message::new(text)
}

fn when(event: &Event) -> String {
    match (event.starts_at, event.tentative_from, event.tentative_to) {
        (Some(start), ..) => format!("<t:{0}:f> (<t:{0}:R>)", start.as_second()),
        (None, Some(from), Some(to)) if from != to => {
            format!("maybe {} to {}", day(from), day(to))
        }
        (None, Some(from), _) => format!("maybe {}", day(from)),
        _ => "no date yet".into(),
    }
}

fn day(date: Date) -> String {
    date.strftime("%b %-d").to_string()
}

fn details(event: &Event, today: Date) -> Message {
    let mut text = format!("**{}**", event.name.expose());
    match event.status {
        EventStatus::Draft => text.push_str(" (draft)"),
        EventStatus::Completed => text.push_str(" (over)"),
        EventStatus::Cancelled => text.push_str(" (cancelled)"),
        EventStatus::Published | EventStatus::Other => {}
    }
    let _ = write!(text, "\n{}", when(event));
    if let Some(place) = &event.location {
        let _ = write!(text, " · {}", place.expose());
    }
    let design = &event.design;
    let _ = write!(text, "\n**Design:** ");
    text.push_str(match design.indicator {
        DesignState::NeedsDesign => "needed, not requested yet",
        DesignState::Requested => "in progress",
        DesignState::NotNeeded => "not needed",
        DesignState::Done => "done",
        DesignState::Other => "see the dashboard",
    });
    if design.open > 0 {
        let _ = write!(text, ", {} open", design.open);
        if let Some(due) = design.due_date {
            let _ = write!(text, ", due {}", day(due));
        }
    }
    let bought = &event.purchases;
    text.push_str("\n**Purchases:** ");
    if bought.waiting + bought.approved + bought.done == 0 {
        text.push_str("none");
    } else {
        let _ = write!(
            text,
            "{} waiting for approval, {} approved, {} done",
            bought.waiting, bought.approved, bought.done
        );
        if let Some(date) = bought.needed_by {
            let _ = write!(text, ", needed by {}", day(date));
        }
    }
    let _ = write!(text, "\n**RSVPs:** {}", event.rsvps.registered);
    if let Some(capacity) = event.capacity {
        let _ = write!(text, " of {capacity}");
    }
    if event.rsvps.checked_in > 0 {
        let _ = write!(text, ", {} came", event.rsvps.checked_in);
    }
    let lead = event.lead.as_ref().map(|lead| format!("{} (lead)", lead.name.expose()));
    let others: Vec<_> =
        event.hosts.iter().filter(|host| Some(*host) != event.lead.as_ref()).cloned().collect();
    let people: Vec<String> =
        lead.into_iter().chain(Some(names(&others))).filter(|name| !name.is_empty()).collect();
    let hosts = if people.is_empty() { "nobody yet".into() } else { people.join(", ") };
    let _ = write!(text, "\n**Hosts:** {hosts}");
    if !event.host_teams.is_empty() {
        let _ = write!(text, " · {}", names(&event.host_teams));
    }
    for late in late(event, today) {
        let _ = write!(text, "\n**Late:** {}", late.text());
    }
    Message::new(text)
}

/// Something that was due before today.
struct Late {
    what: What,
    due: Date,
}

#[derive(Clone, Copy)]
enum What {
    Design,
    Purchases,
}

impl Late {
    fn text(&self) -> String {
        let what = match self.what {
            What::Design => "the design was due",
            What::Purchases => "purchases were needed by",
        };
        format!("{what} {}", day(self.due))
    }

    /// The date is in it: when that thing is done and the next one is late, that is new.
    fn id(&self, event: &Event) -> String {
        let what = match self.what {
            What::Design => "design",
            What::Purchases => "purchases",
        };
        format!("{}:{what}:{}", event.id, self.due)
    }
}

fn late(event: &Event, today: Date) -> Vec<Late> {
    if matches!(event.status, EventStatus::Completed | EventStatus::Cancelled) {
        return vec![];
    }
    let (design, bought) = (&event.design, &event.purchases);
    let due = [
        (What::Design, design.due_date.filter(|_| design.open > 0)),
        (What::Purchases, bought.needed_by.filter(|_| bought.waiting + bought.approved > 0)),
    ];
    let late = due.into_iter().filter_map(|(what, due)| Some(Late { what, due: due? }));
    late.filter(|late| late.due < today).collect()
}

/// Whether everyone who sees the channel is an officer, now. In doubt no.
async fn may_post(app: &App, channel: ChannelId) -> bool {
    let answer = app.only_officers_see(channel).await;
    match &answer {
        Ok(true) => {}
        Ok(false) => tracing::warn!("not only officers see the channel for late events"),
        Err(error) => tracing::warn!(%error, "who sees the channel for late events is not known"),
    }
    answer.unwrap_or(false)
}

/// Posts what became late since the last time, in one message. What was posted once is never
/// repeated. Only published events are named, and only where nobody but officers can read it. What is
/// held back is not lost: it is posted when both are so.
#[async_trait]
impl JobHandler for Countdown {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let store = &app.services.store;
        let restore = new_restore(app, LATE).await?;
        let channel = store.settings().get(&LATE_EVENT_CHANNEL).await?;
        let now = app.now().to_zoned_datetime(app.time_zone().await?);
        // After a restore it looks at once, wherever and whenever it may post.
        if restore.is_none() && (channel.is_none() || !HOURS.contains(&now.hour())) {
            return Ok(());
        }
        let events = app.services.dashboard.events(Reader::Dobby, &EventQuery::default()).await;
        let events = match events {
            Err(error) if error.kind() == ErrorKind::NotConfigured => return Ok(()),
            events => events?,
        };
        let published = |event: &&Event| event.status == EventStatus::Published;
        let events: Vec<_> = events.iter().rev().filter(published).collect();
        if let Some(restore) = restore {
            for event in events {
                for late in late(event, now.date()) {
                    store.notices().claim(LATE, &late.id(event), "", None, app.now()).await?;
                }
            }
            return restore_noted(app, LATE, &restore).await;
        }
        let Some(channel) = channel else { return Ok(()) };
        if events.iter().all(|event| late(event, now.date()).is_empty()) {
            return Ok(());
        }
        // Last, because roles and channels change.
        if !may_post(app, channel).await {
            return Ok(());
        }
        let mut text = String::new();
        let mut claimed = vec![];
        for event in events {
            for late in late(event, now.date()) {
                let id = late.id(event);
                if store.notices().claim(LATE, &id, "", None, app.now()).await? {
                    let _ = write!(text, "\n- **{}**: {}", event.name.expose(), late.text());
                    claimed.push(id);
                }
            }
        }
        if claimed.is_empty() {
            return Ok(());
        }
        let message = Message::new(format!("Dobby noticed that something is late:{text}"))
            .then("\n`/event` shows more. Dobby says this once.");
        let sent = app.services.discord.send(Destination::Channel(channel), &message).await;
        if let Err(error) = sent {
            if error.kind().had_no_effect() {
                for id in claimed {
                    store.notices().release(LATE, &id).await?;
                }
            }
            return Err(Error::new(error.kind(), "posting what is late").caused_by(error));
        }
        Ok(())
    }
}
