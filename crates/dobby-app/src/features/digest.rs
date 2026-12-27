//! The weekly digest: one short post with decisions, what is due and late, and upcoming events. Code
//! writes it; the model has no part in it. A week with nothing to say has no post.

use super::tasks::{ACCESS, text, today};
use crate::{
    App, Feature,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Result, Sensitive,
    ids::ChannelId,
    output::Message,
    ports::discord::{ChannelPlace, Destination},
    schedule::{MissedRun, Schedule},
    visibility::VisibleChannels,
};
use dobby_store::{ClaimedJob, RESTORED_AT, Setting};
use jiff::{SignedDuration, Timestamp, ToSpan, civil::Date, tz::TimeZone};
use std::{
    collections::{BTreeMap, HashSet, btree_map::Entry},
    sync::Arc,
};

/// Where the digest goes. Dobby's page sets it together with [`DIGEST_SCHEDULE`], or clears both.
pub const DIGEST_CHANNEL: Setting<ChannelId> = Setting::new("digest_channel");

/// When, always a `Schedule::Week` in the club's time zone. A static, for `When::Setting`.
pub static DIGEST_SCHEDULE: Setting<Schedule> = Setting::new("digest_schedule");

const DAYS_AHEAD: i64 = 7;
const WEEK: SignedDuration = SignedDuration::from_hours(7 * 24);
/// Of each section. The rest is counted.
const MAX_LINES: usize = 5;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Digest::new(Arc::new(NotBuilt)))]
}

/// What other lanes know that the digest shows.
#[async_trait]
pub trait DigestSources: Send + Sync {
    /// The channels with decisions made since then.
    async fn places(&self, app: &App, since: Timestamp) -> Result<Vec<ChannelPlace>>;

    /// The decisions made since then in these channels, each as one line, newest last. Only current
    /// ones, through the `readable_` view.
    async fn decisions(
        &self,
        app: &App,
        since: Timestamp,
        channels: &VisibleChannels,
    ) -> Result<Vec<Sensitive>>;

    /// What every officer may see of these days, the first one at the top. No drafts, and nothing that
    /// was cancelled.
    async fn events(&self, app: &App, from: Date, to: Date) -> Result<Vec<DigestEvent>>;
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
    async fn places(&self, _: &App, _: Timestamp) -> Result<Vec<ChannelPlace>> {
        Ok(vec![])
    }

    async fn decisions(
        &self,
        _: &App,
        _: Timestamp,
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
            when: When::Setting(&DIGEST_SCHEDULE),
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
        let Some(channel) = store.settings().get(&DIGEST_CHANNEL).await? else {
            tracing::warn!("the digest has a time and no channel, so it is not posted");
            return Ok(());
        };
        // One from before a restore may have been posted.
        let restored_at = store.settings().get(&RESTORED_AT).await?;
        if restored_at.is_some_and(|at| job.occurrence <= at) {
            return Ok(());
        }
        let Some(message) = self.write(app, job, channel).await? else { return Ok(()) };
        if !store.digests().claim(job.occurrence, app.now()).await? {
            return Ok(());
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
    ) -> Result<Option<Message>> {
        let (store, zone, today) = (&app.services.store, app.time_zone().await?, today(app).await?);
        let until = today.saturating_add(DAYS_AHEAD.days());
        // After a missed week, two weeks of decisions, but no more.
        let previous = store.digests().previous(job.occurrence).await?;
        let since = previous.unwrap_or(job.occurrence - WEEK).max(job.occurrence - WEEK * 2);

        let mut places = store.tasks().places(until).await?;
        places.extend(self.sources.places(app, since).await?);
        let mut known = HashSet::new();
        places.retain(|place| known.insert(*place));
        let visible = if places.is_empty() {
            VisibleChannels::default()
        } else {
            app.services.discord.visible_to_all_of(channel, &places).await?
        };

        let decisions = self.sources.decisions(app, since, &visible).await?;
        let decisions = decisions.iter().map(|decision| text::plain(decision.expose())).collect();
        let (mut due, mut late) = (vec![], vec![]);
        let (mut names, mut is_officer) = (text::Names::default(), BTreeMap::new());
        for task in store.tasks().due_by(until, &visible).await? {
            if let Entry::Vacant(new) = is_officer.entry(task.owner) {
                new.insert(app.access_level(task.owner, None).await? >= ACCESS);
            }
            // Someone who left can't look after it any more.
            if !is_officer[&task.owner] {
                continue;
            }
            let owner = names.of(app, task.owner).await?;
            let is_late = task.due.is_some_and(|due| due < today);
            let line = format!(
                "**{}**, {} ({owner})",
                text::plain(task.title.expose()),
                text::due(task.due, today)
            );
            if is_late { late.push(line) } else { due.push(line) }
        }
        let events = match self.sources.events(app, today, until).await {
            Ok(events) => events.iter().map(|event| describe(event, &zone, today)).collect(),
            // The rest of the digest can do without them, but only after another try.
            Err(error) if error.kind().may_pass() && job.attempt < job.max_attempts => {
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(%error, "the digest is posted without events");
                vec![]
            }
        };

        let sections =
            [("Decided", decisions), ("Due this week", due), ("Late", late), ("Coming up", events)];
        let text: String = sections.iter().map(|(title, lines)| section(title, lines)).collect();
        Ok((!text.is_empty()).then(|| Message::new(format!("**Weekly digest**{text}"))))
    }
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
        text::plain(event.title.expose()),
        text::date(start.date(), today),
        start.strftime("%H:%M")
    );
    if let Some(venue) = &event.venue {
        line.push_str(&format!(", {}", text::plain(venue.expose())));
    }
    line
}
