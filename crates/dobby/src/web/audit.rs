//! The page with the log of actions, by kind and result.

use super::{
    Shared, Site, failed,
    forms::Fields,
    log::{self, Names, OUTCOMES},
    names::Channels,
    page,
    pages::frame,
    settings::{admin, names_of},
};
use axum::{
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dobby_core::{
    Result,
    action::{TOOLS, known_tool},
    ids::UserId,
};
use dobby_store::{AuditFilter, AuditPage};
use jiff::tz::TimeZone;
use maud::{Markup, html};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::{task::JoinSet, time::timeout};

pub const PLACE: &str = "/audit";
const ENTRIES: u32 = 50;

/// As kept in the log, and as people read it.
const AREAS: [(&str, &str); 5] = [
    ("setting", "Settings"),
    ("memory", "Channels that Dobby remembers"),
    ("task", "Tasks"),
    ("recording", "Recordings of meetings"),
    ("action", "Everything with a card"),
];

/// Only what is on the lists counts. Anything else in an address is as if it weren't there.
fn filter(query: &str) -> AuditFilter {
    let fields = Fields::parse(query.as_bytes());
    let listed = |list: &[(&'static str, &str)], name: &str| {
        list.iter().map(|(kept, _)| *kept).find(|kept| *kept == fields.get(name))
    };
    AuditFilter {
        area: listed(&AREAS, "kind"),
        tool: known_tool(fields.get("kind")),
        outcome: listed(&OUTCOMES, "result"),
        before: fields.get("before").parse().ok(),
    }
}

/// The page's address with this filter. It holds nothing but words from the lists and a number.
fn address(filter: AuditFilter) -> String {
    let kind = filter.area.or(filter.tool.map(|tool| tool.name)).map(str::to_owned);
    let parts = [
        ("kind", kind),
        ("result", filter.outcome.map(str::to_owned)),
        ("before", filter.before.map(|before| before.to_string())),
    ];
    let parts: Vec<_> = parts
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| format!("{name}={value}")))
        .collect();
    if parts.is_empty() { PLACE.into() } else { format!("{PLACE}?{}", parts.join("&")) }
}

/// Such an address again, for someone who comes back from the dashboard.
pub fn way_back(path: &str) -> Option<String> {
    let (place, query) = path.split_once('?').unwrap_or((path, ""));
    (place == PLACE).then(|| address(filter(query)))
}

pub async fn show(State(site): Shared, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let shown = async {
        let filter = filter(query.as_deref().unwrap_or_default());
        let visitor = match admin(&site, &headers, &address(filter)).await? {
            Ok(visitor) => visitor,
            Err(instead) => return Ok(instead),
        };
        let found = site.app.services.store.audit().page(filter, ENTRIES).await?;
        let actors = found.entries.iter().filter_map(|entry| entry.actor).collect();
        let (people, names) = tokio::join!(people(&site, actors), names(&site));
        let zone = site.app.time_zone().await?;
        let content = html! {
            (choices(filter))
            (table(&found, &people, &names, &zone))
            p {
                @if filter.before.is_some() {
                    a href=(address(AuditFilter { before: None, ..filter })) { "Newest" } " "
                }
                @if found.older.is_some() {
                    a href=(address(AuditFilter { before: found.older, ..filter })) { "Older" }
                }
            }
        };
        Ok(page(StatusCode::OK, frame("Audit log", Some((&visitor, PLACE)), &content)))
    };
    shown.await.unwrap_or_else(|error| failed(&error))
}

fn choices(filter: AuditFilter) -> Markup {
    let kind = filter.area.or(filter.tool.map(|tool| tool.name));
    html! {
        form class="filter" method="get" action=(PLACE) {
            label {
                "Kind"
                select name="kind" {
                    option value="" { "Everything" }
                    @for (kept, says) in AREAS {
                        option value=(kept) selected[kind == Some(kept)] { (says) }
                    }
                    optgroup label="Only cards to" {
                        @for tool in &TOOLS {
                            option value=(tool.name) selected[kind == Some(tool.name)] { (tool.does) }
                        }
                    }
                }
            }
            label {
                "Result"
                select name="result" {
                    option value="" { "Any" }
                    @for (kept, says) in OUTCOMES {
                        option value=(kept) selected[filter.outcome == Some(kept)] { (says) }
                    }
                }
            }
            button { "Show" }
        }
    }
}

/// `who` has the names of those who are still in the server.
fn table(
    found: &AuditPage,
    who: &BTreeMap<UserId, String>,
    names: &Names,
    zone: &TimeZone,
) -> Markup {
    if found.entries.is_empty() {
        return html! { p { "Nothing in the log fits." } };
    }
    html! {
        p { "Newest first. Times are the club's." }
        div class="wide" tabindex="0" role="region" aria-label="Audit log" {
            table {
                thead { tr { th { "When" } th { "Who" } th { "What" } th { "Result" } } }
                tbody {
                    @for entry in &found.entries {
                        tr {
                            td { (entry.at.to_zoned_datetime(zone.clone()).strftime("%Y-%m-%d %H:%M")) }
                            td {
                                @match entry.actor {
                                    None => "Dobby",
                                    Some(actor) => (who.get(&actor).cloned()
                                        .unwrap_or_else(|| actor.to_string())),
                                }
                            }
                            td class="long" { (log::what(entry, names)) }
                            td { (log::outcome(entry)) }
                        }
                    }
                }
            }
        }
    }
}

/// Names from Discord, as many as come in time. The page shows an ID for the others.
async fn people(site: &Site, ids: BTreeSet<UserId>) -> BTreeMap<UserId, String> {
    let mut asked = JoinSet::new();
    for id in ids {
        let app = Arc::clone(&site.app);
        asked.spawn(async move { app.services.discord.member(id).await });
    }
    let mut names = BTreeMap::new();
    let _ = timeout(site.wait_for_names, async {
        while let Some(answer) = asked.join_next().await {
            if let Ok(Ok(Some(member))) = answer {
                names.insert(member.user, member.display_name.into_exposed());
            }
        }
    })
    .await;
    names
}

async fn names(site: &Site) -> Names {
    let discord = &site.app.services.discord;
    let (channels, roles) = tokio::join!(
        timeout(site.wait_for_names, discord.channels()),
        timeout(site.wait_for_names, discord.roles())
    );
    Names {
        channels: Channels::new(channels.ok().and_then(Result::ok).unwrap_or_default()),
        roles: names_of(roles.ok().and_then(Result::ok).unwrap_or_default()),
    }
}
