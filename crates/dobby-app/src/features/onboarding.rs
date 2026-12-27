//! Welcoming new officers: one DM, once, when someone new with a linked Discord account is on the
//! dashboard. Who was there when Dobby started for the first time, or on a restored backup, gets none.

use crate::{
    App, Feature,
    dashboard::{go_on, names, new_restore, restore_noted, send_again},
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result,
    ids::UserId,
    output::{Link, LinkPolicy, Message},
    ports::{
        dashboard::{Event, EventQuery, Officer, Reader, Ref},
        discord::Destination,
    },
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, Setting};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// What a new officer should do, in order. Unset: [`CHECKLIST`].
pub const ONBOARDING_CHECKLIST: Setting<Vec<String>> = Setting::new("onboarding_checklist");
/// Where to find things. An admin chooses them, so their sites are trusted.
pub const ONBOARDING_LINKS: Setting<Vec<OnboardingLink>> = Setting::new("onboarding_links");

const CHECKLIST: [&str; 4] = [
    "Fill in your profile on the officer dashboard.",
    "Check there, under Settings → Calendar, where your meeting invitations go.",
    "Say hello to your team.",
    "Send me `/help` to see what I can do for you.",
];
const WELCOMED: &str = "officer";
const MAX_TEAMMATES: usize = 10;
const MAX_EVENTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingLink {
    pub label: String,
    pub url: String,
}

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Onboarding)]
}

struct Onboarding;

impl Feature for Onboarding {
    fn name(&self) -> &'static str {
        "onboarding"
    }

    /// `dashboard::feed` looks as soon as officers change there. This finds who joined the server later.
    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "new_officers",
            when: When::Every(Schedule::Minutes { minutes: 60 }),
            missed: MissedRun::RunOnce,
            max_attempts: 1,
            runner: Runner::Everyday,
            handler: Box::new(Onboarding),
        }]
    }
}

#[async_trait]
impl JobHandler for Onboarding {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        match welcome(app).await {
            Err(error) if error.kind() == ErrorKind::NotConfigured => Ok(()),
            result => result,
        }
    }
}

/// Safe to repeat.
pub(crate) async fn welcome(app: &App) -> Result<()> {
    let restore = new_restore(app, WELCOMED).await?;
    let officers = app.services.dashboard.officers().await?;
    let notices = app.services.store.notices();
    // Also those without Discord: linking it later doesn't make them new.
    let known = officers.iter().map(|officer| officer.id.clone()).collect();
    let is_first = notices.begin(WELCOMED, known, app.now()).await?;
    if let Some(restore) = &restore {
        for officer in &officers {
            notices.claim(WELCOMED, &officer.id, "", None, app.now()).await?;
        }
        restore_noted(app, WELCOMED, restore).await?;
    }
    if is_first || restore.is_some() {
        return Ok(());
    }
    let mut failed = None;
    for officer in &officers {
        if let Err(error) = welcome_one(app, officer, &officers).await {
            go_on(&mut failed, error);
        }
    }
    failed.map_or(Ok(()), Err)
}

async fn welcome_one(app: &App, officer: &Officer, officers: &[Officer]) -> Result<()> {
    let notices = app.services.store.notices();
    let Some(person) = officer.discord_id.filter(|_| officer.active) else { return Ok(()) };
    if notices.get(WELCOMED, &officer.id).await?.is_some() {
        return Ok(());
    }
    // Someone who isn't in the server yet can't get a DM. They are looked at again later.
    if app.services.discord.member(person).await?.is_none() {
        return Ok(());
    }
    let message = message(app, officer, officers).await?;
    if !notices.claim(WELCOMED, &officer.id, "", None, app.now()).await? {
        return Ok(());
    }
    let Err(error) = send(app, person, &message).await else { return Ok(()) };
    if send_again(error.kind()) {
        notices.release(WELCOMED, &officer.id).await?;
    }
    // Closed DMs stay closed: asking again would not be "once".
    Err(error)
}

async fn send(app: &App, person: UserId, message: &Message) -> Result<()> {
    app.services.discord.send(Destination::Person(person), message).await.map(drop)
}

async fn message(app: &App, officer: &Officer, officers: &[Officer]) -> Result<Message> {
    let settings = app.services.store.settings();
    let checklist = settings.get(&ONBOARDING_CHECKLIST).await?;
    let checklist = checklist.unwrap_or_else(|| CHECKLIST.map(str::to_owned).to_vec());
    let mut text = format!(
        "Welcome to the officers, {}! I'm Dobby, and I help with events, tasks and requests. \
         Dobby is happy you're here.",
        officer.name.expose()
    );
    if !checklist.is_empty() {
        text.push_str("\n\n**To start with**");
    }
    for (number, step) in (1..).zip(&checklist) {
        let _ = write!(text, "\n{number}. {step}");
    }
    if !officer.teams.is_empty() {
        let _ = write!(text, "\n\n**Your team:** {}", names(&officer.teams));
        let mates = teammates(officer, officers);
        if !mates.is_empty() {
            let _ = write!(text, "\nWith {}", mates.join(", "));
        }
        // The welcome matters more than this part of it.
        let events = app.services.dashboard.events(Reader::Dobby, &EventQuery::default()).await;
        for event in ours(&events.unwrap_or_default(), &officer.teams) {
            let _ = write!(text, "\n- Coming up: {}", event.name.expose());
            if let Some(start) = event.starts_at {
                let _ = write!(text, ", <t:{}:f>", start.as_second());
            }
        }
    }
    let links = settings.get(&ONBOARDING_LINKS).await?.unwrap_or_default();
    Ok(links.iter().filter_map(link).fold(Message::new(text), Message::link))
}

fn teammates(officer: &Officer, officers: &[Officer]) -> Vec<String> {
    let is_mate = |other: &&Officer| {
        other.active
            && other.id != officer.id
            && other.teams.iter().any(|team| shares(officer, team))
    };
    let mates = officers.iter().filter(is_mate).take(MAX_TEAMMATES);
    mates.map(|mate| mate.name.expose().to_owned()).collect()
}

fn shares(officer: &Officer, team: &Ref) -> bool {
    officer.teams.iter().any(|own| own.id == team.id)
}

/// The next events of these teams.
fn ours<'a>(events: &'a [Event], teams: &'a [Ref]) -> impl Iterator<Item = &'a Event> {
    let is_ours = |event: &&Event| {
        event.host_teams.iter().any(|host| teams.iter().any(|team| team.id == host.id))
    };
    events.iter().rev().filter(is_ours).take(MAX_EVENTS)
}

fn link(link: &OnboardingLink) -> Option<Link> {
    let host = Url::parse(&link.url).ok()?.host_str()?.to_owned();
    let made = LinkPolicy::new([host]).link(&link.label, &link.url);
    made.inspect_err(|error| tracing::warn!(%error, "a link for new officers can't be used")).ok()
}
