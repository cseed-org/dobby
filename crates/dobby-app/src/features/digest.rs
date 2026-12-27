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
    ports::discord::{ChannelPlace, Destination},
    schedule::MissedRun,
    visibility::VisibleChannels,
};
use dobby_store::{ClaimedJob, RESTORED_AT};
use jiff::{SignedDuration, Timestamp, ToSpan, civil::Date, tz::TimeZone};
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
/// before it, and the next one goes on from there.
const UNTIL_FOUND: SignedDuration = SignedDuration::from_hours(24);
const MAX_DECISION_CHARS: usize = 150;
const MAX_EVENT_CHARS: usize = 80;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Digest::new(Arc::new(NotBuilt)))]
}

/// What other lanes know that the digest shows.
#[async_trait]
pub trait DigestSources: Send + Sync {
    /// The channels with decisions made in this time.
    async fn places(&self, app: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>>;

    /// The decisions made in this time in these channels, newest first, each in a few words. Only
    /// current ones, through the `readable_` view.
    async fn decisions(
        &self,
        app: &App,
        made: Range<Timestamp>,
        channels: &VisibleChannels,
    ) -> Result<Vec<Sensitive>>;

    /// What every officer may see of these days, the first one at the top. No drafts, and nothing that
    /// was cancelled. Asked only for a channel that [`only_officers_read`](Self::only_officers_read).
    async fn events(&self, app: &App, from: Date, to: Date) -> Result<Vec<DigestEvent>>;

    /// Whether everyone who can read the channel is an officer, asked for afresh each time. False until
    /// the Discord port can tell, so events stay out of the digest.
    async fn only_officers_read(&self, _app: &App, _channel: ChannelId) -> Result<bool> {
        Ok(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DigestEvent {
    pub title: Sensitive,
    pub starts_at: Timestamp,
    pub venue: Option<Sensitive>,
}

/// Until the memory lane reads decisions and the dashboard lane reads events for Dobby itself.
struct NotBuilt;

#[async_trait]
impl DigestSources for NotBuilt {
    async fn places(&self, _: &App, _: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        Ok(vec![])
    }

    async fn decisions(
        &self,
        _: &App,
        _: Range<Timestamp>,
        _: &VisibleChannels,
    ) -> Result<Vec<Sensitive>> {
        Ok(vec![])
    }

    async fn events(&self, _: &App, _: Date, _: Date) -> Result<Vec<DigestEvent>> {
        Ok(vec![])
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
        let mut events = vec![];
        if self.may_have_events(app, channel).await {
            events = self.events(app, job, today, until).await?;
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
        let mut known = HashSet::new();
        places.retain(|place| known.insert(*place));
        let visible = if places.is_empty() {
            VisibleChannels::default()
        } else {
            app.services.discord.visible_to_all_of(channel, &places).await?
        };
        if !events.is_empty() && !self.may_have_events(app, channel).await {
            events.clear();
        }

        let decisions = self.sources.decisions(app, made, &visible).await?;
        let decisions =
            decisions.iter().map(|decision| brief(decision, MAX_DECISION_CHARS)).collect();
        let (mut due, mut late) = (vec![], vec![]);
        for task in store.tasks().due_by(until, &visible).await? {
            let Some(owner) = officers.get(&task.owner) else { continue };
            let is_late = task.due.is_some_and(|due| due < today);
            let line = format!(
                "**{}**, {} ({owner})",
                text::plain(task.title.expose()),
                text::due(task.due, today)
            );
            if is_late { late.push(line) } else { due.push(line) }
        }
        let events = events.iter().map(|event| describe(event, &zone, today)).collect();

        let sections =
            [("Decided", decisions), ("Due this week", due), ("Late", late), ("Coming up", events)];
        let text: String = sections.iter().map(|(title, lines)| section(title, lines)).collect();
        Ok((!text.is_empty()).then(|| Message::new(format!("**Weekly digest**{text}"))))
    }

    async fn may_have_events(&self, app: &App, channel: ChannelId) -> bool {
        let answer = self.sources.only_officers_read(app, channel).await;
        if let Err(error) = &answer {
            tracing::warn!(%error, "who reads the digest is not known, so it has no events");
        }
        answer.unwrap_or(false)
    }

    async fn events(
        &self,
        app: &App,
        job: &ClaimedJob,
        from: Date,
        to: Date,
    ) -> Result<Vec<DigestEvent>> {
        match self.sources.events(app, from, to).await {
            // The rest of the digest can do without them, but only after another try.
            Err(error) if !error.kind().may_pass() || job.attempt >= job.max_attempts => {
                tracing::warn!(%error, "the digest is posted without events");
                Ok(vec![])
            }
            events => events,
        }
    }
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

fn describe(event: &DigestEvent, zone: &TimeZone, today: Date) -> String {
    let start = event.starts_at.to_zoned_datetime(zone.clone());
    let mut line = format!(
        "**{}**, {} at {}",
        brief(&event.title, MAX_EVENT_CHARS),
        text::date(start.date(), today),
        start.strftime("%H:%M")
    );
    if let Some(venue) = &event.venue {
        line.push_str(&format!(", {}", brief(venue, MAX_EVENT_CHARS)));
    }
    line
}
