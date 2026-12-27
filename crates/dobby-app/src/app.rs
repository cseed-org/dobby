use crate::{Registry, events::Turn, jobs::Answering};
use dobby_core::{
    Error, Result,
    access::{AccessLevel, AccessPolicy},
    clock::Clock,
    ids::{ChannelId, GuildId, RoleId, UserId},
    ports::{Connectors, Dashboard, Discord, Model, Transcriber},
    redaction::Redactor,
};
use dobby_store::{Setting, Store};
use jiff::{Timestamp, tz::TimeZone};
use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::AtomicUsize},
};
use tokio_util::task::TaskTracker;

/// Which Discord roles give which access.
pub const ACCESS_POLICY: Setting<AccessPolicy> = Setting::new("access_policy");

/// The club's time zone, for due dates, quiet hours and everything else that is local. Read it with
/// [`App::time_zone`]. Change it only with `DigestPlan::changes_for_zone`, which moves the digest too.
pub const TIME_ZONE: Setting<String> = Setting::new("time_zone");
pub const DEFAULT_TIME_ZONE: &str = "America/Los_Angeles";

/// The world outside the features. Tests put fakes and a temporary database here.
#[derive(Clone)]
pub struct Services {
    pub store: Store,
    pub clock: Arc<dyn Clock>,
    pub redactor: Arc<dyn Redactor>,
    pub discord: Arc<dyn Discord>,
    pub model: Arc<dyn Model>,
    pub dashboard: Arc<dyn Dashboard>,
    pub connectors: Arc<dyn Connectors>,
    pub transcriber: Arc<dyn Transcriber>,
}

/// What every handler gets. Shared as `Arc<App>`, because work goes on in tasks of its own.
pub struct App {
    pub services: Services,
    pub registry: Registry,
    /// Answers and approved actions that are under way. Dobby waits for them a moment when it stops.
    pub tasks: TaskTracker,
    pub(crate) turn: Turn,
    /// How many [`Hiding`](crate::events::Hiding) exist.
    pub(crate) hiding: Arc<AtomicUsize>,
    pub(crate) answering: Arc<Answering>,
}

/// Who is asking, and from where. Code fills it in from Discord; the model never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    pub user: UserId,
    pub level: AccessLevel,
    pub channel: ChannelId,
    /// `None` in a DM.
    pub guild: Option<GuildId>,
}

impl App {
    pub fn new(services: Services, registry: Registry) -> Self {
        Self {
            services,
            registry,
            tasks: TaskTracker::new(),
            turn: Turn::default(),
            hiding: Arc::default(),
            answering: Arc::default(),
        }
    }

    pub fn now(&self) -> Timestamp {
        self.services.clock.now()
    }

    pub async fn time_zone(&self) -> Result<TimeZone> {
        let name = self.services.store.settings().get(&TIME_ZONE).await?;
        TimeZone::get(name.as_deref().unwrap_or(DEFAULT_TIME_ZONE))
            .map_err(|error| Error::internal("reading the club's time zone").caused_by(error))
    }

    /// The person's level now. Pass the roles if Discord just sent them, as it does with a command
    /// used in the server; otherwise they are looked up. Someone who left is a guest.
    pub async fn access_level(
        &self,
        user: UserId,
        roles: Option<&BTreeSet<RoleId>>,
    ) -> Result<AccessLevel> {
        let policy = self.services.store.settings().get(&ACCESS_POLICY).await?.unwrap_or_default();
        if let Some(roles) = roles {
            return Ok(policy.level(roles));
        }
        let member = self.services.discord.member(user).await?;
        Ok(member.map_or(AccessLevel::Guest, |member| policy.level(&member.roles)))
    }
}
