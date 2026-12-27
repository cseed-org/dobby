//! The HTML. maud escapes everything that is put in.

use super::{
    Visitor,
    log::{self, Names},
    settings::Current,
    welcome,
};
use dobby_app::{connectors::health::ServiceHealth, features::digest::DigestPlan};
use dobby_core::{
    access::AccessLevel,
    ids::{ChannelId, RoleId, UserId},
    ports::connectors::ConnectionStatus,
    schedule::Weekday,
};
use dobby_store::{AuditEntry, DigestEnd, LastDigest};
use jiff::{Timestamp, tz::TimeZone};
use maud::{DOCTYPE, Markup, html};
use std::collections::BTreeMap;

pub const DAYS: [(&str, Weekday); 7] = [
    ("Monday", Weekday::Monday),
    ("Tuesday", Weekday::Tuesday),
    ("Wednesday", Weekday::Wednesday),
    ("Thursday", Weekday::Thursday),
    ("Friday", Weekday::Friday),
    ("Saturday", Weekday::Saturday),
    ("Sunday", Weekday::Sunday),
];

/// In the order of the choices, with what the form sends.
pub const LEVELS: [(&str, AccessLevel); 5] = [
    ("No access", AccessLevel::Guest),
    ("Member", AccessLevel::Member),
    ("Officer", AccessLevel::Officer),
    ("Director", AccessLevel::Director),
    ("Leadership", AccessLevel::Leadership),
];

/// What a level may do. Everyone gets answers only from channels that they can see.
const fn may(level: AccessLevel) -> &'static str {
    match level {
        AccessLevel::Guest => "Dobby doesn't answer their questions.",
        AccessLevel::Member => "Can ask Dobby questions in chat.",
        AccessLevel::Officer => {
            "Can also use everything else, such as tasks, documents, posts and Instagram messages, and \
             approve what another officer asked for."
        }
        AccessLevel::Director => "The same as Officer for now.",
        AccessLevel::Leadership => {
            "Can also see and delete the open tasks of people who aren't officers any more."
        }
    }
}

fn frame(title: &str, visitor: Option<(&Visitor, &str)>, content: &Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · Dobby" }
                link rel="stylesheet" href="/style.css";
            }
            body {
                @if let Some((visitor, here)) = visitor {
                    nav aria-label="Dobby" {
                        (tab("/", "Status", here))
                        @if visitor.session.admin_until.is_some() {
                            (tab("/settings", "Settings", here))
                            (tab("/audit", "Audit log", here))
                        }
                        // It needs the microphone, which a framed page doesn't get.
                        a href="/recorder" target="_blank" rel="noopener" { "Recorder (new tab)" }
                        form method="post" action="/sign-out" {
                            (key(visitor))
                            button { "Sign out" }
                            small { "Only of Dobby. Signing out of the dashboard doesn't sign you out here." }
                        }
                    }
                }
                main { h1 { (title) } (content) }
            }
        }
    }
}

fn tab(to: &str, name: &str, here: &str) -> Markup {
    html! { a href=(to) aria-current=[(to == here).then_some("page")] { (name) } }
}

fn key(visitor: &Visitor) -> Markup {
    html! { input type="hidden" name="key" value=(visitor.session.form_key); }
}

pub fn message(title: &str, text: &str) -> Markup {
    frame(title, None, &html! { p { (text) } p { a href="/" { "Back to Dobby's page" } } })
}

/// The answer to a form while the dashboard is asked again. The browser goes on by itself.
pub fn renewing() -> Markup {
    let content = html! {
        p { "Asking the dashboard if you are still an admin. Your change is saved right after that." }
        p { a href="/settings" { "Go on" } }
    };
    frame("One moment", None, &content)
}

/// Someone else is saving, and Discord may be slow. Their form is kept meanwhile.
pub fn busy() -> Markup {
    let content = html! {
        p { "Someone else is saving. Your change isn't saved yet." }
        p { a href="/settings" { "Try again" } }
    };
    frame("Try again", None, &content)
}

pub fn sign_in_problem(text: &str) -> Markup {
    let content = html! {
        p { (text) }
        p { a href="/" { "Sign in again" } }
        p { a href="/" target="_blank" rel="noopener" { "Open Dobby in its own tab" } }
    };
    frame("Sign in", None, &content)
}

pub fn not_set_up() -> axum::response::Html<String> {
    let text = html! {
        p { "Dobby is running, but its page isn't set up. On Dobby's machine, run "
            code { "docker compose run --rm dobby setup" } " and then restart Dobby." }
    };
    axum::response::Html(frame("Not set up yet", None, &text).into_string())
}

pub fn home(
    visitor: &Visitor,
    discord_answers: bool,
    services: &[ServiceHealth],
    zone: &TimeZone,
) -> Markup {
    let content = html! {
        section {
            h2 { "Discord" }
            @if discord_answers { p { "Connected." } }
            @else { p class="bad" { "Discord doesn't answer Dobby." } }
        }
        section {
            h2 { "Connected services" }
            div class="wide" tabindex="0" role="region" aria-label="Connected services" {
                table {
                    thead { tr { th { "Service" } th { "Now" } th { "Last 24 hours" } } }
                    tbody { @for service in services { (service_row(service, zone)) } }
                }
            }
        }
        p class="quiet" {
            "The model isn't checked here, because waking it up costs money. "
            code { "dobby doctor" } " on Dobby's machine checks everything."
        }
    };
    frame("Status", Some((visitor, "/")), &content)
}

fn service_row(health: &ServiceHealth, zone: &TimeZone) -> Markup {
    let (status, is_bad) = match health.status {
        Some(ConnectionStatus::Connected) => ("Connected", false),
        Some(ConnectionStatus::Expired) => ("Sign-in expired", true),
        Some(ConnectionStatus::NotConnected) => ("Not connected", false),
        None => ("No answer", true),
    };
    let at = |time: Timestamp| time.to_zoned_datetime(zone.clone()).strftime("%H:%M").to_string();
    html! {
        tr {
            th scope="row" { (health.service.name()) }
            td class=[is_bad.then_some("bad")] { (status) }
            td {
                @if health.worked + health.failed == 0 { "No calls" }
                @else { (health.worked) " worked, " (health.failed) " failed" }
                @if let Some(failed) = health.last_failed { br; "Last failure at " (at(failed)) }
            }
        }
    }
}

/// One setting with its own button. `was` is what it was when the page was made.
fn setting(visitor: &Visitor, to: &str, title: &str, was: &str, content: &Markup) -> Markup {
    html! {
        section {
            h2 id=(to) { (title) }
            form method="post" action={ "/settings/" (to) } aria-labelledby=(to) {
                (key(visitor))
                input type="hidden" name="was" value=(was);
                (content)
                button { "Save" }
            }
        }
    }
}

fn channel_choice(current: &Current, label: &str, chosen: Option<ChannelId>, none: &str) -> Markup {
    let unknown = chosen.filter(|chosen| !current.channels.has(*chosen));
    html! {
        label {
            (label)
            select name="channel" {
                option value="" selected[chosen.is_none()] { (none) }
                @for channel in current.channels.ids().chain(unknown) {
                    option value=(channel) selected[chosen == Some(channel)] {
                        (current.channels.name(channel))
                    }
                }
            }
        }
    }
}

pub fn settings(visitor: &Visitor, current: &Current, notice: Option<&str>) -> Markup {
    let set =
        |to, title, content: Markup| setting(visitor, to, title, &current.version(to), &content);
    let content = html! {
        @if let Some(notice) = notice { p class="notice" role="status" { (notice) } }
        @if !current.discord_answers {
            p class="bad" { "Discord doesn't answer, so names are missing and little can be changed." }
        }
        (set("roles", "Who may use Dobby", roles(current)))
        (set("memory", "Channels Dobby remembers", memory(current)))
        (set("digest", "Weekly digest", digest(current)))
        (set("late-events", "Late events", html! {
            (channel_choice(
                current, "Say here when something for an event is late", current.late_events, "Nowhere",
            ))
            p class="quiet" { "Only a channel that just officers can read works." }
        }))
        (set("approvals", "Approvals", html! {
            (channel_choice(
                current, "Ask here when a second officer has to approve something", current.approvals,
                "Where it was asked for, if only officers read it",
            ))
            p class="quiet" {
                "Best choose one: a second officer easily misses a request inside someone's thread, and \
                 elsewhere Dobby refuses to ask for approval. \
                 Drafts are shown there, so only a channel that just officers can read works."
            }
        }))
        (set("relay", "Instagram messages", channel_choice(
            current, "Pass Instagram DMs on to. Everyone who can read the channel sees what people outside the club write", current.relay, "Off",
        )))
        (set("welcome", "Welcome for new officers", welcome::form(&current.welcome, current.typed.as_ref())))
        (set("time-zone", "Time zone", html! {
            label {
                "The club's time zone, such as America/Los_Angeles"
                input name="zone" value=(current.zone) required autocomplete="off";
            }
            p class="quiet" {
                "It has to be the same as the club's time zone in the officer dashboard. Otherwise \
                 events at the edge of a week can be missing from the digest."
            }
        }))
    };
    frame("Settings", Some((visitor, "/settings")), &content)
}

fn roles(current: &Current) -> Markup {
    let level = |role: &RoleId| current.policy.level(&[*role].into());
    html! {
        dl {
            @for (name, level) in LEVELS { dt { (name) } dd { (may(level)) } }
        }
        @for (role, name) in &current.roles {
            label {
                (name)
                select name={ "role-" (role) } {
                    @for (choice, at) in LEVELS {
                        option value=(choice) selected[at == level(role)] { (choice) }
                    }
                }
            }
        }
        p class="quiet" {
            "The server's owner and administrators see every channel. For any channel to count as for officers \
             only, give the owner an officer role. Take the Administrator permission from each role that isn't \
             for officers, or make the role Officer or higher: everyone who has it then gets officer access."
        }
    }
}

fn memory(current: &Current) -> Markup {
    let unknown = current.remembered.iter().copied().filter(|on| !current.channels.has(*on));
    html! {
        p {
            "Dobby keeps messages from the ticked channels and their threads for up to 90 days. Summaries and \
             decisions made from them stay until the channel is turned off."
        }
        fieldset {
            @for channel in current.channels.ids().chain(unknown) {
                label class="tick" {
                    input type="checkbox" name="channel" value=(channel)
                        checked[current.remembered.contains(&channel)];
                    (current.channels.name(channel))
                }
            }
        }
    }
}

pub fn last_digest(last: &LastDigest, zone: &str) -> String {
    let zone = TimeZone::get(zone).unwrap_or(TimeZone::UTC);
    let day = last.due.to_zoned_datetime(zone).strftime("%a, %b %-d").to_string();
    match last.end {
        DigestEnd::Posted => format!("Last one: posted on {day}."),
        DigestEnd::NotPosted => format!(
            "Last one: could not be posted on {day}. Check that the channel is still there and that Dobby may \
             write in it."
        ),
        DigestEnd::Unsure => format!(
            "Last one: Discord didn't answer on {day}, so it may be missing. Dobby doesn't post it again."
        ),
    }
}

fn digest(current: &Current) -> Markup {
    let day = current.digest.map_or(Weekday::Monday, |plan| plan.day);
    let time = current.digest.map_or_else(|| "09:00".into(), |plan| clock(&plan));
    html! {
        (channel_choice(current, "Post it in", current.digest.map(|plan| plan.channel), "Off"))
        p class="quiet" {
            "Upcoming events are in it only if everyone who can read this channel is an officer."
        }
        label {
            "Day"
            select name="day" {
                @for (name, choice) in DAYS {
                    option value=(name) selected[choice == day] { (name) }
                }
            }
        }
        @if let Some(last) = &current.last_digest { p class="quiet" { (last_digest(last, &current.zone)) } }
        label { "Time, in " (current.zone) input type="time" name="time" value=(time) required; }
    }
}

fn clock(plan: &DigestPlan) -> String {
    plan.time.strftime("%H:%M").to_string()
}

/// Turning channels off deletes, so it is asked again. The form sends the same once more.
pub fn confirm_forget(
    visitor: &Visitor,
    current: &Current,
    ticked: &[ChannelId],
    off: &[ChannelId],
) -> Markup {
    let content = html! {
        p { "Dobby will delete the messages, summaries and decisions it keeps from:" }
        ul { @for channel in off { li { (current.channels.name(*channel)) } } }
        p {
            "Their threads are included, and so are tasks that Dobby found there and nobody accepted. \
             Accepted tasks and decisions from meetings stay. Older backups still hold the summaries and \
             decisions."
        }
        p {
            "This can't be undone. Discord itself keeps its messages, but if you turn a channel on again, \
             Dobby reads at most the last 90 days."
        }
        form method="post" action="/settings/memory" {
            (key(visitor))
            input type="hidden" name="was" value=(current.version("memory"));
            input type="hidden" name="sure" value="yes";
            @for channel in ticked { input type="hidden" name="channel" value=(channel); }
            button { "Turn off and delete" }
        }
        p { a href="/settings" { "Keep them" } }
    };
    frame("Turn memory off?", Some((visitor, "/settings")), &content)
}

/// `who` has the names of those who are still in the server.
pub fn audit(
    visitor: &Visitor,
    entries: &[AuditEntry],
    who: &BTreeMap<UserId, String>,
    names: &Names,
    zone: &TimeZone,
) -> Markup {
    let content = html! {
        p { "The latest " (entries.len()) " changes, newest first. Times are the club's." }
        div class="wide" tabindex="0" role="region" aria-label="Audit log" {
            table {
                thead { tr { th { "When" } th { "Who" } th { "What" } th { "Result" } } }
                tbody {
                    @for entry in entries {
                        tr {
                            td { (entry.at.to_zoned_datetime(zone.clone()).strftime("%Y-%m-%d %H:%M")) }
                            td {
                                @match entry.actor {
                                    None => "Dobby",
                                    Some(actor) => (who.get(&actor).cloned()
                                        .unwrap_or_else(|| actor.to_string())),
                                }
                            }
                            td { (log::what(entry, names)) }
                            td { (log::outcome(entry)) }
                        }
                    }
                }
            }
        }
    };
    frame("Audit log", Some((visitor, "/audit")), &content)
}
