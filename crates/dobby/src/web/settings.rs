//! Dobby's settings, for dashboard admins.

use super::{
    Shared, Site, Visitor, ask_to_sign_in, failed,
    forms::Fields,
    go,
    names::Channels,
    page,
    pages::{self, Notice},
    posted,
    sign_in::{same, sha256},
    welcome::Typed,
};
use axum::{
    body::Body,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::Response,
};
use dobby_app::{
    app::{ACCESS_POLICY, DEFAULT_TIME_ZONE, TIME_ZONE},
    connectors::documents::{self, NOTION_PARENT},
    dashboard::status::Known,
    features::{
        confirmations::APPROVALS_CHANNEL,
        countdown::LATE_EVENT_CHANNEL,
        digest::{self, DigestPlan},
        onboarding::Welcome,
    },
    memory,
};
use dobby_core::{
    Error, ErrorKind, Result,
    access::{AccessLevel, AccessPolicy},
    ids::{ChannelId, RoleId},
    ports::discord::RoleInfo,
};
use dobby_store::{LastDigest, SettingChange};
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::timeout;

/// Everything that the page shows, as it is now.
pub struct Current {
    pub discord_answers: bool,
    pub channels: Channels,
    /// Without `@everyone`, which would let everyone in.
    pub roles: BTreeMap<RoleId, String>,
    pub policy: AccessPolicy,
    pub remembered: BTreeSet<ChannelId>,
    pub digest: Option<DigestPlan>,
    pub last_digest: Option<LastDigest>,
    pub late_events: Option<ChannelId>,
    pub approvals: Option<ChannelId>,
    pub relay: Option<ChannelId>,
    /// The ID of the Notion page that new pages go under.
    pub notion_page: Option<String>,
    pub zone: String,
    pub dashboard_gives_zone: bool,
    pub welcome: Welcome,
    /// The setting that was refused, and what someone typed for it.
    pub typed: Option<(String, Fields)>,
}

impl Current {
    async fn read(site: &Site) -> Result<Self> {
        let services = &site.app.services;
        let settings = services.store.settings();
        let (channels, roles) = tokio::join!(services.discord.channels(), services.discord.roles());
        let discord_answers = channels.is_ok() && roles.is_ok();
        Ok(Self {
            discord_answers,
            channels: Channels::new(channels.unwrap_or_default()),
            roles: names_of(roles.unwrap_or_default()),
            policy: settings.get(&ACCESS_POLICY).await?.unwrap_or_default(),
            remembered: services.store.channels().remembered().await?.into_keys().collect(),
            digest: DigestPlan::read(&services.store).await?,
            last_digest: services.store.digests().last().await?,
            late_events: settings.get(&LATE_EVENT_CHANNEL).await?,
            approvals: settings.get(&APPROVALS_CHANNEL).await?.flatten(),
            relay: site.app.dm_relay().await?,
            notion_page: settings.get(&NOTION_PARENT).await?,
            zone: settings.get(&TIME_ZONE).await?.unwrap_or_else(|| DEFAULT_TIME_ZONE.into()),
            dashboard_gives_zone: Known::read(&services.store).await?.gives_time_zone,
            welcome: Welcome::read(&services.store).await?,
            typed: None,
        })
    }

    /// Changes whenever this setting does, so that nobody overwrites what they didn't see.
    pub fn version(&self, what: &str) -> String {
        let value = match what {
            "roles" => format!("{:?}", self.policy),
            "memory" => format!("{:?}", self.remembered),
            "digest" => format!("{:?} {}", self.digest, self.zone),
            "late-events" => format!("{:?}", self.late_events),
            "approvals" => format!("{:?}", self.approvals),
            "relay" => format!("{:?}", self.relay),
            "welcome" => format!("{:?}", self.welcome),
            "notion" => format!("{:?}", self.notion_page),
            _ => self.zone.clone(),
        };
        sha256(&[what, " ", &value]).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
    }

    /// Whether no role gives access. One that Discord no longer lists doesn't count.
    pub fn nobody_may(&self) -> bool {
        nobody_may(&self.policy, self.discord_answers.then_some(&self.roles))
    }

    /// What someone typed for this setting, if it was refused.
    pub fn typed(&self, what: &str) -> Option<&Fields> {
        self.typed.as_ref().filter(|(refused, _)| refused == what).map(|(_, fields)| fields)
    }

    /// Why a channel or role can't be chosen that Discord didn't list.
    const fn unless_away(&self, text: &'static str) -> &'static str {
        if self.discord_answers { text } else { AWAY }
    }

    const fn no_channel(&self) -> &'static str {
        self.unless_away(NO_CHANNEL)
    }
}

/// `roles` are the server's, if Discord told them.
pub fn nobody_may(policy: &AccessPolicy, roles: Option<&BTreeMap<RoleId, String>>) -> bool {
    let chosen: BTreeSet<_> = policy.officers().union(&policy.member).copied().collect();
    !chosen.iter().any(|role| roles.is_none_or(|roles| roles.contains_key(role)))
}

/// Without `@everyone`.
pub fn names_of(roles: Vec<RoleInfo>) -> BTreeMap<RoleId, String> {
    let names = roles.into_iter().map(|role| (role.id, role.name.into_exposed()));
    names.filter(|(_, name)| name != "@everyone").collect()
}

fn not_admin() -> Response {
    let text = "Only dashboard admins can see and change Dobby's settings.";
    page(StatusCode::FORBIDDEN, pages::message("Settings", text))
}

/// Who may see `page` now, or what to answer instead. Whoever was an admin a while ago goes to the
/// dashboard and back, which needs no click.
pub async fn admin(
    site: &Site,
    headers: &HeaderMap,
    page: &str,
) -> Result<std::result::Result<Visitor, Response>> {
    let Some(visitor) = site.visitor(headers).await? else {
        return Ok(Err(ask_to_sign_in(site, page)?));
    };
    Ok(match visitor.session.admin_until {
        None => {
            // What they sent while they were an admin doesn't count any more.
            site.take_form(visitor.session.user);
            Err(not_admin())
        }
        Some(until) if until <= site.app.now() => Err(ask_to_sign_in(site, page)?),
        Some(_) => Ok(visitor),
    })
}

pub async fn show(State(site): Shared, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let shown = async {
        let visitor = match admin(&site, &headers, "/settings").await? {
            Ok(visitor) => visitor,
            Err(instead) => return Ok(instead),
        };
        if let Some(form) = site.take_form(visitor.session.user) {
            return apply(&site, &visitor, form.what, form.fields).await;
        }
        let current = Current::read(&site).await?;
        let query = Fields::parse(query.as_deref().unwrap_or_default().as_bytes());
        let saved = pages::known_setting(query.get("saved"));
        let notice = saved.map(|(what, _)| Notice { what, text: "Saved.", is_saved: true });
        Ok(page(StatusCode::OK, pages::settings(&visitor, &current, notice.as_ref())))
    };
    shown.await.unwrap_or_else(|error| failed(&error))
}

pub async fn save(
    State(site): Shared,
    Path(what): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let saved = async {
        let back = pages::known_setting(&what)
            .map_or_else(|| "/settings".into(), |(what, _)| format!("/settings#{what}"));
        let (visitor, fields) = match posted(&site, &headers, body, &back).await? {
            Ok(posted) => posted,
            Err(refused) => return Ok(refused),
        };
        let user = visitor.session.user;
        match visitor.session.admin_until {
            None => Ok(not_admin()),
            Some(until) if until <= site.app.now() => {
                site.keep_form(user, what, fields);
                let mut response = page(StatusCode::OK, pages::renewing());
                let to_settings = HeaderValue::from_static("0;url=/settings");
                response.headers_mut().insert(HeaderName::from_static("refresh"), to_settings);
                Ok(response)
            }
            Some(_) => apply(&site, &visitor, what, fields).await,
        }
    };
    saved.await.unwrap_or_else(|error| failed(&error))
}

/// Saves one setting for an admin and shows the page again.
async fn apply(site: &Site, visitor: &Visitor, what: String, fields: Fields) -> Result<Response> {
    let by = visitor.session.user;
    let Ok(_alone) = timeout(site.wait_to_save, site.saving.lock()).await else {
        // Trying again opens Settings, which saves it then.
        site.keep_form(by, what, fields);
        return Ok(page(StatusCode::SERVICE_UNAVAILABLE, pages::busy()));
    };
    let (what, fields) = (what.as_str(), &fields);
    let mut current = Current::read(site).await?;
    let answer = |status, current: &Current, text: &str| {
        let notice = Notice { what, text, is_saved: false };
        page(status, pages::settings(visitor, current, Some(&notice)))
    };
    if !same(&current.version(what), fields.get("was")) {
        let mut text = "Someone changed this in the meantime. Nothing was saved. Look again.";
        // It can take long to write. The others are quick, and there the new value is of more use.
        if what == "welcome" {
            text = "Someone changed this in the meantime. Nothing was saved. What you typed is still in \
                    the fields, and theirs is below them. Saving again replaces theirs.";
            current.typed = Some((what.into(), fields.clone()));
        }
        return Ok(answer(StatusCode::CONFLICT, &current, text));
    }
    let outcome = match what {
        "memory" => change_memory(site, visitor, &current, fields).await?,
        "approvals" => match chosen_channel(&current, fields, current.approvals) {
            Ok(channel) => match site.app.set_approvals_channel(channel, by).await {
                Err(error) if error.kind() == ErrorKind::NotAllowed => {
                    Outcome::refused(error.user_text())
                }
                Err(error) if no_answer(&error) => Outcome::refused(AWAY),
                saved => {
                    saved?;
                    Outcome::Saved
                }
            },
            Err(text) => Outcome::refused(text),
        },
        "relay" => match channel_to_post_in(site, &current, fields, current.relay).await? {
            // Everything remembered from it would go, and only turning it off asks first.
            Ok(Some(channel)) if current.remembered.contains(&channel) => {
                Outcome::refused(REMEMBERED)
            }
            Ok(channel) => {
                site.app.set_dm_relay(channel, by).await?;
                // Something other than this page may have turned its memory on just now.
                memory::keep_relay_out(&site.app).await?;
                Outcome::Saved
            }
            Err(text) => Outcome::refused(text),
        },
        _ => match change(site, &current, what, fields).await? {
            Ok(changes) => {
                let settings = site.app.services.store.settings();
                settings.apply(changes, Some(by), site.app.now()).await?;
                Outcome::Saved
            }
            Err(text) => Outcome::refused(text),
        },
    };
    Ok(match outcome {
        // To another page, so that reloading it doesn't send the form again.
        Outcome::Saved => go(&format!("/settings?saved={what}#{what}"), &[]),
        // Of several channels, some may be on now.
        Outcome::Refused(status, text) => {
            let mut now = Current::read(site).await?;
            now.typed = Some((what.into(), fields.clone()));
            answer(status, &now, &text)
        }
        Outcome::Ask(question) => question,
    })
}

enum Outcome {
    Saved,
    Refused(StatusCode, String),
    Ask(Response),
}

impl Outcome {
    fn refused(text: &str) -> Self {
        let status =
            if text == AWAY { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::BAD_REQUEST };
        Self::Refused(status, text.to_owned())
    }
}

fn no_answer(error: &Error) -> bool {
    matches!(error.kind(), ErrorKind::Unavailable | ErrorKind::Timeout)
}

const AWAY: &str =
    "Discord doesn't answer Dobby, so nothing was saved. Try again in a few minutes.";
const NOT_ONLY_OFFICERS: &str = "People who aren't officers can read that channel, or Dobby can't tell. \
     What is late for an event would show there, so nothing was saved. The server's owner and \
     administrators see every channel: the owner needs an officer role, and each role with Administrator \
     must itself be an officer role.";
const REMEMBERED: &str = "Dobby remembers that channel, and may never remember what people outside the \
     club write. Turn its memory off first, or choose another channel. Nothing was saved.";
const NO_WRITING: &str = "Dobby can't use that channel. It must see it, read its history, and send \
     messages and files there. Nothing was saved.";
const NO_CHANNEL: &str = "Dobby can't see that channel. Nothing was saved.";

fn chosen_channel(
    current: &Current,
    fields: &Fields,
    before: Option<ChannelId>,
) -> std::result::Result<Option<ChannelId>, &'static str> {
    let text = fields.get("channel");
    if text.is_empty() {
        return Ok(None);
    }
    let chosen: Option<ChannelId> = text.parse().ok();
    let is_known = chosen.is_some_and(|one| current.channels.has(one)) || chosen == before;
    if is_known && chosen.is_some() { Ok(chosen) } else { Err(current.no_channel()) }
}

/// The same for a channel that Dobby will post in.
async fn channel_to_post_in(
    site: &Site,
    current: &Current,
    fields: &Fields,
    before: Option<ChannelId>,
) -> Result<std::result::Result<Option<ChannelId>, &'static str>> {
    let Ok(Some(channel)) = chosen_channel(current, fields, before) else {
        return Ok(chosen_channel(current, fields, before));
    };
    match site.app.can_write_in(channel).await {
        Ok(true) => Ok(Ok(Some(channel))),
        Ok(false) => Ok(Err(NO_WRITING)),
        Err(error) if no_answer(&error) => Ok(Err(AWAY)),
        Err(error) => Err(error),
    }
}

/// What to save, or why not. Only what Discord has now can be chosen, or what was chosen before.
async fn change(
    site: &Site,
    current: &Current,
    what: &str,
    fields: &Fields,
) -> Result<std::result::Result<Vec<SettingChange>, &'static str>> {
    let store = &site.app.services.store;
    let channel = |before| channel_to_post_in(site, current, fields, before);
    match what {
        "late-events" => match channel(current.late_events).await? {
            Ok(Some(chosen)) => match site.app.only_officers_see(chosen).await {
                Ok(true) => Ok(Ok(vec![SettingChange::set(&LATE_EVENT_CHANNEL, &chosen)?])),
                Ok(false) => Ok(Err(NOT_ONLY_OFFICERS)),
                Err(error) if no_answer(&error) => Ok(Err(AWAY)),
                Err(error) => Err(error),
            },
            Ok(None) => Ok(Ok(vec![SettingChange::clear(&LATE_EVENT_CHANNEL)])),
            Err(text) => Ok(Err(text)),
        },
        "roles" => match policy(current, fields) {
            Ok(policy) => Ok(Ok(vec![SettingChange::set(&ACCESS_POLICY, &policy)?])),
            Err(text) => Ok(Err(text)),
        },
        "welcome" => match Typed::of(fields).welcome().changes() {
            Err(error) if error.kind() == ErrorKind::InvalidInput => Ok(Err(error.user_text())),
            changes => changes.map(Ok),
        },
        "notion" => match fields.get("page") {
            "" => Ok(Ok(vec![SettingChange::clear(&NOTION_PARENT)])),
            link => match documents::page_from_link(&site.app, link).await {
                Ok(id) => Ok(Ok(vec![SettingChange::set(&NOTION_PARENT, &id)?])),
                Err(error) => Ok(Err(error.user_text())),
            },
        },
        "time-zone" if current.dashboard_gives_zone => {
            Ok(Err("The officer dashboard says which time zone it is. Change it there."))
        }
        "time-zone" => {
            let zone = fields.get("zone");
            if jiff::tz::TimeZone::get(zone).is_err() {
                return Ok(Err("That isn't a time zone, such as America/Los_Angeles."));
            }
            digest::catch_up_in_zone(&site.app, zone).await?;
            DigestPlan::changes_for_zone(store, zone).await.map(Ok)
        }
        "digest" => {
            let channel = match channel(current.digest.map(|plan| plan.channel)).await? {
                Ok(channel) => channel,
                Err(text) => return Ok(Err(text)),
            };
            let day = pages::DAYS.into_iter().find(|(name, _)| *name == fields.get("day"));
            let time = jiff::civil::Time::strptime("%H:%M", fields.get("time"));
            let (Some((_, day)), Ok(time)) = (day, time) else {
                return Ok(Err("Choose a day and a time, such as 09:00."));
            };
            let plan = channel.map(|channel| DigestPlan { channel, day, time });
            DigestPlan::changes(plan, &current.zone).map(Ok)
        }
        _ => Ok(Err("There is no such setting.")),
    }
}

/// Roles that Discord doesn't show now keep what they have.
fn policy(current: &Current, fields: &Fields) -> std::result::Result<AccessPolicy, &'static str> {
    const WRONG: &str = "That role isn't on the server. Nothing was saved.";
    let mut policy = current.policy.clone();
    for (role, choice) in fields.roles().ok_or(WRONG)? {
        let level = pages::LEVELS.into_iter().find(|(name, _)| *name == choice);
        let (Some((_, level)), true) = (level, current.roles.contains_key(&role)) else {
            return Err(current.unless_away(WRONG));
        };
        for (roles, gives) in [
            (&mut policy.member, AccessLevel::Member),
            (&mut policy.officer, AccessLevel::Officer),
            (&mut policy.director, AccessLevel::Director),
            (&mut policy.leadership, AccessLevel::Leadership),
        ] {
            if gives == level {
                roles.insert(role);
            } else {
                roles.remove(&role);
            }
        }
    }
    Ok(policy)
}

async fn change_memory(
    site: &Site,
    visitor: &Visitor,
    current: &Current,
    fields: &Fields,
) -> Result<Outcome> {
    let Some(ticked) = fields.channels("channel") else {
        return Ok(Outcome::refused(NO_CHANNEL));
    };
    let on: BTreeSet<_> = ticked.difference(&current.remembered).copied().collect();
    let off: BTreeSet<_> = current.remembered.difference(&ticked).copied().collect();
    if on.iter().any(|channel| !current.channels.has(*channel)) {
        return Ok(Outcome::refused(current.no_channel()));
    }
    if !off.is_empty() && fields.get("sure") != "yes" {
        let (ticked, off): (Vec<_>, Vec<_>) =
            (ticked.into_iter().collect(), off.into_iter().collect());
        let question = pages::confirm_forget(visitor, current, &ticked, &off);
        return Ok(Outcome::Ask(page(StatusCode::OK, question)));
    }
    let by = visitor.session.user;
    if !on.is_empty() {
        let Some(guild) = site.guild else {
            return Ok(Outcome::refused("Run dobby setup first, and choose the server there."));
        };
        let mut problem = None;
        for channel in &on {
            if let Err(error) = memory::turn_on(&site.app, guild, *channel, by).await {
                let is_only_this_one = error.kind() == ErrorKind::InvalidInput;
                problem = Some(error);
                if !is_only_this_one {
                    break;
                }
            }
        }
        if let Some(error) = problem {
            return not_all(site, current, &on, &off, &error).await;
        }
    }
    for channel in off {
        // The channel is off then, but someone read the database for so long that a copy of what
        // was deleted may be left in its log.
        memory::turn_off(&site.app, channel, by).await.map_err(|error| {
            error.told(
                "Dobby may not have deleted everything yet. Look at Settings: if a channel is still \
                 ticked, turn it off again. Otherwise the rest goes within ten minutes.",
            )
        })?;
    }
    Ok(Outcome::Saved)
}

/// Says what was turned on and what wasn't.
async fn not_all(
    site: &Site,
    current: &Current,
    on: &BTreeSet<ChannelId>,
    off: &BTreeSet<ChannelId>,
    error: &Error,
) -> Result<Outcome> {
    let remembered = site.app.services.store.channels().remembered().await?;
    let (done, not): (Vec<_>, Vec<_>) =
        on.iter().partition(|channel| remembered.contains_key(channel));
    let names = &current.channels;
    let mut text = String::new();
    if !done.is_empty() {
        text += &format!("Turned on: {}. ", names.names(done));
    }
    if !not.is_empty() {
        text += &format!("Not turned on: {}. ", names.names(not));
    }
    if !off.is_empty() {
        text += &format!("Not turned off: {}. ", names.names(off));
    }
    let is_refused = error.kind() == ErrorKind::InvalidInput;
    text += if no_answer(error) { "Discord doesn't answer Dobby." } else { error.user_text() };
    let status = if is_refused { StatusCode::BAD_REQUEST } else { StatusCode::SERVICE_UNAVAILABLE };
    Ok(Outcome::Refused(status, text))
}
