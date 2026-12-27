//! Tells the dashboard every minute that Dobby runs, and keeps what it answers: what this dashboard
//! has, the club's time zone, and until when Dobby's key works.

use crate::{App, app::TIME_ZONE, features::digest::DigestPlan};
use dobby_core::{
    Error, ErrorKind, Result,
    ports::dashboard::{BotAnswer, BotStatus, Told},
};
use dobby_store::{Setting, SettingChange};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::watch;

/// The dashboard never wants two within a minute, so a call that failed waits for the next one too.
const EVERY: Duration = Duration::from_secs(60);
/// When asking again soon would change nothing: an older dashboard, a refused key, or a bug.
const LATER: Duration = Duration::from_secs(10 * 60);
const SOON: SignedDuration = SignedDuration::from_hours(30 * 24);
/// Of the dashboard's words. It has a handful.
const MAX_WORDS: usize = 100;

/// The dashboard's word for `POST officers/check`.
pub const OFFICERS_CHECK: &str = "officers-check";

/// What the dashboard said last. It stays over a restart, and while the dashboard is away.
pub const KNOWN: Setting<Known> = Setting::new("dashboard_known").by_dobby();

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    /// `None` if this dashboard doesn't say. Dobby then tries whatever it is asked for.
    pub features: Option<Vec<String>>,
    /// Then nobody has to choose it on Dobby's page. The zone itself is in [`TIME_ZONE`].
    pub gives_time_zone: bool,
    pub key_ends: Option<Timestamp>,
    pub refusal: Option<Refusal>,
}

/// Who turns Dobby away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    Dashboard,
    CloudflareAccess,
}

impl Known {
    /// When the key ends, if that is in less than 30 days or past.
    pub fn ends_soon(&self, now: Timestamp) -> Option<Timestamp> {
        self.key_ends.filter(|end| now.duration_until(*end) < SOON)
    }
}

impl App {
    /// Fails, with a text for whoever asked, if the dashboard has said what it has and this is missing.
    pub async fn need_from_dashboard(&self, feature: &str) -> Result<()> {
        let known = self.services.store.settings().get(&KNOWN).await?.unwrap_or_default();
        if known.features.is_none_or(|has| has.iter().any(|word| word == feature)) {
            return Ok(());
        }
        Err(Error::new(ErrorKind::NotConfigured, "using what this dashboard doesn't have").told(
            "That needs a newer version of the officer dashboard. Ask an admin to update it.",
        ))
    }
}

/// One start of Dobby, as the dashboard hears of it.
pub struct Reporter {
    version: String,
    started_at: Timestamp,
    said: Said,
}

/// What the log has said, so that it says each thing once.
#[derive(Default)]
struct Said {
    how: Option<How>,
    broken: Vec<&'static str>,
    key_ends: Option<Timestamp>,
}

#[derive(Clone, PartialEq, Eq)]
enum How {
    Heard(Vec<String>),
    TooOld,
    Refused(Refusal),
    Failed(ErrorKind),
}

/// Runs until Dobby stops. No failure matters to anything else, and the next call makes up for it.
pub async fn tell(app: &App, version: &str, mut stopping: watch::Receiver<bool>) {
    let mut reporter = Reporter::new(version, app.now());
    while !*stopping.borrow() {
        let pause = tokio::select! {
            pause = reporter.once(app) => pause,
            _ = stopping.wait_for(|stop| *stop) => return,
        };
        if tokio::time::timeout(pause, stopping.wait_for(|stop| *stop)).await.is_ok() {
            return;
        }
    }
}

impl Reporter {
    pub fn new(version: &str, now: Timestamp) -> Self {
        // To the second, as the dashboard wants it.
        let started_at = Timestamp::from_second(now.as_second()).unwrap_or(now);
        Self { version: version.to_owned(), started_at, said: Said::default() }
    }

    /// Tells it once, and returns how long to wait before the next time.
    pub async fn once(&mut self, app: &App) -> Duration {
        let checks = app.checks.all(app.services.store.works());
        let broken = checks.iter().filter(|check| !check.ok).map(|check| check.name);
        let broken: Vec<_> = broken.collect();
        if broken != self.said.broken {
            tracing::info!(
                broken = broken.join(" "),
                "which parts of Dobby don't work has changed"
            );
            self.said.broken = broken;
        }
        let (version, started_at) = (self.version.clone(), self.started_at);
        let status = BotStatus { version, started_at, practice_mode: None, checks };
        let how = match app.services.dashboard.tell(&status).await {
            Ok(told) => keep(app, told, &mut self.said).await,
            Err(error) => Err(error),
        };
        let how = match how {
            Ok(how) => how,
            // The start has said so already.
            Err(error) if error.kind() == ErrorKind::NotConfigured => return LATER,
            Err(error) => {
                let how = How::Failed(error.kind());
                if self.said.how.as_ref() != Some(&how) {
                    tracing::warn!(%error, "the dashboard can't be told that Dobby runs");
                }
                how
            }
        };
        let pause = match how {
            How::TooOld | How::Refused(_) | How::Failed(ErrorKind::InvalidInput) => LATER,
            How::Heard(_) | How::Failed(_) => EVERY,
        };
        if self.said.how.as_ref() != Some(&how) {
            log(&how);
            self.said.how = Some(how);
        }
        pause
    }
}

fn log(how: &How) {
    match how {
        How::Heard(features) => {
            tracing::info!(features = features.join(" "), "the dashboard knows that Dobby runs");
        }
        How::TooOld => {
            tracing::info!("this dashboard is too old to be told that Dobby runs");
        }
        How::Refused(Refusal::Dashboard) => tracing::error!(
            "the dashboard refuses Dobby's key: get a new one, run setup dashboard and restart Dobby"
        ),
        How::Refused(Refusal::CloudflareAccess) => {
            tracing::error!("Cloudflare Access doesn't let Dobby through to the dashboard");
        }
        How::Failed(_) => {}
    }
}

/// Saves what is new.
async fn keep(app: &App, told: Told, said: &mut Said) -> Result<How> {
    let store = &app.services.store;
    let before = store.settings().get(&KNOWN).await?.unwrap_or_default();
    let mut changes = Vec::new();
    let (known, how) = match told {
        Told::Heard(BotAnswer { mut features, club_time_zone, key }) => {
            features.retain(|word| is_word(word));
            features.truncate(MAX_WORDS);
            let zone = club_time_zone.filter(|zone| TimeZone::get(zone).is_ok());
            if let Some(zone) = &zone
                && store.settings().get(&TIME_ZONE).await?.as_ref() != Some(zone)
            {
                changes = DigestPlan::changes_for_zone(store, zone).await?;
            }
            let known = Known {
                features: Some(features.clone()),
                gives_time_zone: zone.is_some(),
                key_ends: key.and_then(|key| key.expires_at),
                refusal: None,
            };
            (known, How::Heard(features))
        }
        Told::TooOld => (Known::default(), How::TooOld),
        Told::KeyRefused => refused(&before, Refusal::Dashboard),
        Told::StoppedAtTheDoor => refused(&before, Refusal::CloudflareAccess),
    };
    let ends = known.ends_soon(app.now());
    if let Some(end) = ends.filter(|_| ends != said.key_ends) {
        let days = app.now().duration_until(end).as_hours() / 24;
        tracing::warn!(days, "Dobby's key for the dashboard ends soon");
    }
    said.key_ends = ends;
    if known != before {
        changes.push(SettingChange::set(&KNOWN, &known)?);
    }
    if !changes.is_empty() {
        store.settings().apply(changes, None, app.now()).await?;
    }
    Ok(how)
}

fn refused(before: &Known, by: Refusal) -> (Known, How) {
    (Known { refusal: Some(by), ..before.clone() }, How::Refused(by))
}

/// They go into the log, so nothing else may.
fn is_word(text: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=40).contains(&text.len()) && text.chars().all(is_plain)
}
