//! The weekly digest: one short post with decisions, what is due and late, and upcoming events. Code
//! writes it; the model has no part in it. A week with nothing to say has no post.

mod plan;

pub use plan::DigestPlan;

use super::tasks::{ACCESS, text, today};
use crate::{
    App, Feature,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::ChannelId,
    output::Message,
    ports::{
        dashboard::{Event, EventQuery, EventStatus, Reader},
        discord::{ChannelPlace, Destination},
    },
    schedule::MissedRun,
    visibility::VisibleChannels,
};
use dobby_store::{ClaimedJob, Decision, RESTORED_AT};
use jiff::{SignedDuration, Timestamp, ToSpan, civil::Date, tz::TimeZone};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
    sync::Arc,
};

const DAYS_AHEAD: i64 = 7;
const WEEK: SignedDuration = SignedDuration::from_hours(7 * 24);
/// Of each section. The rest is counted.
const MAX_LINES: usize = 5;
/// Between two digests, by when they were due. Otherwise a new day, time or time zone would post the
/// same things again. A little less than 4 days, because one of them can be an hour shorter.
const AT_LEAST_BETWEEN: SignedDuration = SignedDuration::from_hours(90);
/// Dobby finds a decision only once its channel is quiet. So each digest covers the time up to a day
/// before it, and the next one goes on from there. When summaries take longer than that, it says so.
const UNTIL_FOUND: SignedDuration = SignedDuration::from_hours(24);
/// More than any digest counts.
const MAX_DECISIONS: u32 = 200;
const MAX_DECISION_CHARS: usize = 150;
const MAX_EVENT_CHARS: usize = 80;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Digest::new(Arc::new(Remembered)))]
}

/// What other lanes know that the digest shows.
#[async_trait]
pub trait DigestSources: Send + Sync {
    /// The channels with decisions made in this time.
    async fn places(&self, app: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>>;

    /// The decisions made in this time in these channels, newest first, each in a few words. Only
    /// current ones, through the `readable_` view. With a note to put behind it if it isn't simply
    /// decided, which stays when the words are shortened.
    async fn decisions(
        &self,
        app: &App,
        made: Range<Timestamp>,
        channels: &VisibleChannels,
    ) -> Result<Vec<(Sensitive, &'static str)>>;

    /// The channels where something from this time was not searched for decisions yet.
    async fn behind(&self, app: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>>;
}

/// What Dobby found in the messages it remembers.
struct Remembered;

#[async_trait]
impl DigestSources for Remembered {
    async fn places(&self, app: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        app.services.store.decisions().places_made(made).await
    }

    async fn decisions(
        &self,
        app: &App,
        made: Range<Timestamp>,
        channels: &VisibleChannels,
    ) -> Result<Vec<(Sensitive, &'static str)>> {
        let found = app.services.store.decisions().made(channels, made, MAX_DECISIONS).await?;
        let describe = |decision: Decision| {
            let (subject, value) = (decision.subject.expose(), decision.value.expose());
            (Sensitive::from(format!("{subject}: {value}")), decision.status.note())
        };
        Ok(found.into_iter().map(describe).collect())
    }

    async fn behind(&self, app: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        app.services.store.messages().places_unsummarized(made).await
    }
}

pub struct Digest {
    sources: Arc<dyn DigestSources>,
}

impl Digest {
    pub fn new(sources: Arc<dyn DigestSources>) -> Self {
        Self { sources }
    }
}

/// Before the club moves to another time zone: this week's digest still comes if the move jumps over its
/// time, but not at night. A run that comes too close to another one posts nothing.
pub async fn catch_up_in_zone(app: &App, zone: &str) -> Result<()> {
    let now = app.now();
    let Some(due) = DigestPlan::jumped_over(&app.services.store, zone, now).await? else {
        return Ok(());
    };
    let failed = |error| Error::new(ErrorKind::InvalidInput, "moving the digest").caused_by(error);
    let run_at = super::reminders::next_allowed(now, &TimeZone::get(zone).map_err(failed)?)?;
    app.add_job("digest", "digest_after_move".into(), due, run_at, Value::Null).await.map(drop)
}

impl Feature for Digest {
    fn name(&self) -> &'static str {
        "digest"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "digest",
            when: When::Setting(&plan::DIGEST_SCHEDULE),
            missed: MissedRun::RunWithinHours(12),
            // Safe to repeat: the digest is claimed before it is posted.
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(Post { sources: Arc::clone(&self.sources) }),
        }]
    }
}

struct Post {
    sources: Arc<dyn DigestSources>,
}

#[async_trait]
impl JobHandler for Post {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let store = &app.services.store;
        let Some(DigestPlan { channel, .. }) = DigestPlan::read(store).await? else {
            tracing::warn!("the digest is not set up whole, so it is not posted");
            return Ok(());
        };
        // One from before a restore may have been posted.
        let restored_at = store.settings().get(&RESTORED_AT).await?;
        if restored_at.is_some_and(|at| job.occurrence <= at) {
            return Ok(());
        }
        let previous = store.digests().previous(job.occurrence).await?;
        if previous.is_some_and(|last| job.occurrence.duration_since(last) < AT_LEAST_BETWEEN) {
            return Ok(());
        }
        let Some(message) = self.write(app, job, channel, previous).await? else { return Ok(()) };
        if !store.digests().claim(job.occurrence, app.now()).await? {
            // `Digests::last` tells by this that the earlier try may not have arrived.
            return Err(Error::new(ErrorKind::Unsure, "posting the digest in an earlier try"));
        }
        match app.services.discord.send(Destination::Channel(channel), &message).await {
            Ok(_) => Ok(()),
            Err(error) => {
                if super::reminders::surely_not_sent(&error, &message) {
                    store.digests().release(job.occurrence).await?;
                }
                Err(error)
            }
        }
    }
}

impl Post {
    /// `None` when there is nothing to say.
    async fn write(
        &self,
        app: &App,
        job: &ClaimedJob,
        channel: ChannelId,
        previous: Option<Timestamp>,
    ) -> Result<Option<Message>> {
        let (store, zone, today) = (&app.services.store, app.time_zone().await?, today(app).await?);
        let until = today.saturating_add(DAYS_AHEAD.days());
        // After a missed week, two weeks of decisions, but no more.
        let since = previous.unwrap_or(job.occurrence - WEEK).max(job.occurrence - WEEK * 2);
        let made = since - UNTIL_FOUND..job.occurrence - UNTIL_FOUND;

        // What takes long comes first, and texts last: they can be deleted meanwhile.
        let mut only_officers = only_officers_see(app, job, channel).await?;
        let mut events = Some(vec![]);
        if only_officers {
            events = events_of(app, job, today, until).await?;
        }
        let (mut names, mut officers) = (text::Names::default(), BTreeMap::new());
        for owner in store.tasks().owners(until).await? {
            // Someone who left can't look after it any more.
            if app.access_level(owner, None).await? >= ACCESS {
                officers.insert(owner, names.of(app, owner).await?.to_owned());
            }
        }

        let mut places = store.tasks().places(until).await?;
        places.extend(self.sources.places(app, made.clone()).await?);
        places.extend(self.sources.behind(app, made.clone()).await?);
        let mut known = HashSet::new();
        places.retain(|place| known.insert(*place));
        let visible = if places.is_empty() {
            VisibleChannels::default()
        } else {
            app.services.discord.visible_to_all_of(channel, &places).await?
        };
        // Again, because someone may see the channel only since then.
        only_officers = only_officers && only_officers_see(app, job, channel).await?;
        if !only_officers {
            events = Some(vec![]);
        }

        let behind = self.sources.behind(app, made.clone()).await?;
        let is_behind = behind.iter().any(|place| visible.contains(place.id));
        let decisions = self.sources.decisions(app, made, &visible).await?;
        let decisions = decisions
            .iter()
            .map(|(words, note)| format!("{}{note}", brief(words, MAX_DECISION_CHARS - note.len())))
            .collect();
        let (mut due, mut late) = (vec![], vec![]);
        for task in store.tasks().due_by(until, &visible).await? {
            let Some(owner) = officers.get(&task.owner) else { continue };
            let is_late = task.due.is_some_and(|due| due < today);
            // The event can be a draft, which only officers know of.
            let event = task.event.as_ref().filter(|_| only_officers);
            let event = event.map(|event| format!(", for {}", text::plain(event.expose())));
            let line = format!(
                "**{}**, {}{} ({owner})",
                text::plain(task.title.expose()),
                text::due(task.due, today),
                event.unwrap_or_default()
            );
            if is_late { late.push(line) } else { due.push(line) }
        }
        let could_read = events.is_some();
        let events = events.unwrap_or_default();
        let events =
            events.iter().map(|(start, event)| describe(event, *start, &zone, today)).collect();

        let sections =
            [("Decided", decisions), ("Due this week", due), ("Late", late), ("Coming up", events)];
        let mut text: String =
            sections.iter().map(|(title, lines)| section(title, lines)).collect();
        if !could_read {
            text.push_str("\n\nDobby couldn't read the events from the dashboard.");
        }
        // On its own that is no reason for a post. The log tells an admin.
        if is_behind && !text.is_empty() {
            text.push_str("\n\nSummaries are behind, so decisions can be missing.");
        }
        Ok((!text.is_empty()).then(|| Message::new(format!("**Weekly digest**{text}"))))
    }
}

fn may_try_again(error: &Error, job: &ClaimedJob) -> bool {
    error.kind().may_pass() && job.attempt < job.max_attempts
}

/// Whether everyone who sees the channel is an officer. In doubt no, but only after another try.
async fn only_officers_see(app: &App, job: &ClaimedJob, channel: ChannelId) -> Result<bool> {
    match app.only_officers_see(channel).await {
        Err(error) if !may_try_again(&error, job) => {
            tracing::warn!(%error, "who reads the digest is not known, so it names no events");
            Ok(false)
        }
        answer => answer,
    }
}

/// The published events of these days that have a time, the first one at the top. Not from the club's
/// calendar, which lists each event once more. `None` if they could not be read, also after another
/// try. A club without the dashboard has none.
async fn events_of(
    app: &App,
    job: &ClaimedJob,
    from: Date,
    to: Date,
) -> Result<Option<Vec<(Timestamp, Event)>>> {
    let query = EventQuery { from: Some(from), to: Some(to), ..EventQuery::default() };
    let events = match app.services.dashboard.events(Reader::Dobby, &query).await {
        Ok(events) => events,
        Err(error) if error.kind() == ErrorKind::NotConfigured => return Ok(Some(vec![])),
        Err(error) if may_try_again(&error, job) => return Err(error),
        Err(error) => {
            tracing::warn!(%error, "the digest is posted without events");
            return Ok(None);
        }
    };
    let published = events.into_iter().filter(|event| event.status == EventStatus::Published);
    let mut events: Vec<_> =
        published.filter_map(|event| event.starts_at.map(|start| (start, event))).collect();
    events.sort_by_key(|(start, _)| *start);
    Ok(Some(events))
}

/// Someone's words as part of one line.
fn brief(text: &Sensitive, max_chars: usize) -> String {
    text::plain(&text::one_line(text.expose(), max_chars))
}

fn section(title: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let shown: String = lines.iter().take(MAX_LINES).map(|line| format!("\n- {line}")).collect();
    let more = lines.len().saturating_sub(MAX_LINES);
    let more = if more > 0 { format!("\nand {more} more") } else { String::new() };
    format!("\n\n**{title}**{shown}{more}")
}

fn describe(event: &Event, start: Timestamp, zone: &TimeZone, today: Date) -> String {
    let start = start.to_zoned_datetime(zone.clone());
    let mut line = format!(
        "**{}**, {} at {}",
        brief(&event.name, MAX_EVENT_CHARS),
        text::date(start.date(), today),
        start.strftime("%H:%M")
    );
    if let Some(location) = &event.location {
        line.push_str(&format!(", {}", brief(location, MAX_EVENT_CHARS)));
    }
    line
}
