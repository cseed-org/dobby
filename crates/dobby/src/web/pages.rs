//! The HTML. maud escapes everything that is put in.

use super::{Visitor, settings::Current, welcome};
use dobby_app::{
    connectors::{documents::notion_address, health::ServiceHealth},
    features::digest::DigestPlan,
};
use dobby_core::{
    access::AccessLevel,
    ids::{ChannelId, RoleId},
    ports::{connectors::ConnectionStatus, dashboard::NoteDraft},
    schedule::Weekday,
};
use dobby_store::{DigestEnd, LastDigest};
use jiff::{Timestamp, tz::TimeZone};
use maud::{DOCTYPE, Markup, html};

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

pub fn frame(title: &str, visitor: Option<(&Visitor, &str)>, content: &Markup) -> Markup {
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
                    nav class="tabs" aria-label="Dobby" {
                        (tab("/", "Status", here))
                        @if visitor.session.admin_until.is_some() {
                            (tab("/settings", "Settings", here))
                            (tab("/audit", "Audit log", here))
                        }
                        // It needs the microphone, which a framed page doesn't get.
                        a href="/recorder" target="_blank" rel="noopener" aria-label="Recorder, in a new tab" {
                            "Recorder ↗"
                        }
                    }
                }
                main { h1 { (title) } (content) }
                @if let Some((visitor, _)) = visitor {
                    footer {
                        small { "Signing out of the dashboard doesn't sign you out of Dobby's page." }
                        form method="post" action="/sign-out" {
                            (key(visitor))
                            button class="plain" { "Sign out of Dobby" }
                        }
                    }
                }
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

/// `back` is the page of Dobby's that signing in leads to.
pub fn sign_in_problem(text: &str, back: &str) -> Markup {
    let content = html! {
        p { (text) }
        p { a href=(back) { "Sign in again" } }
        p { a href=(back) target="_blank" rel="noopener" { "Open Dobby in its own tab" } }
    };
    frame("Sign in", None, &content)
}

pub fn not_set_up() -> axum::response::Html<String> {
    let text = html! {
        p { "Dobby is running, but its page isn't set up. On Dobby's machine, run "
            code { "./dobby setup" } " and then restart Dobby." }
    };
    axum::response::Html(frame("Not set up yet", None, &text).into_string())
}

pub fn home(
    visitor: &Visitor,
    nobody_may: bool,
    shortage: Option<&str>,
    key_trouble: Option<&str>,
    discord_answers: bool,
    services: &[ServiceHealth],
    zone: &TimeZone,
) -> Markup {
    let content = html! {
        @if nobody_may { (nobody()) }
        @if let Some(shortage) = shortage {
            p class="notice" {
                "Disk space on Dobby's machine: " (shortage) ". Delete there what you don't need, for example with "
                code { "docker image prune" } "."
            }
        }
        @if let Some(trouble) = key_trouble { p class="notice" { (trouble) } }
        section {
            h2 { "Discord" }
            @if discord_answers { p class="good" { "Connected." } }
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

/// As after the installation.
fn nobody() -> Markup {
    html! {
        p class="notice" {
            strong { "Nobody can use Dobby yet." } " "
            a href="/settings#roles" { "Choose which roles may" } "."
        }
    }
}

fn service_row(health: &ServiceHealth, zone: &TimeZone) -> Markup {
    let (status, looks) = match health.status {
        Some(ConnectionStatus::Connected) => ("Connected", "good"),
        Some(ConnectionStatus::Expired) => ("Sign-in expired", "bad"),
        Some(ConnectionStatus::NotConnected) => ("Not connected", ""),
        None => ("No answer", "bad"),
    };
    let at = |time: Timestamp| time.to_zoned_datetime(zone.clone()).strftime("%H:%M").to_string();
    html! {
        tr {
            th scope="row" { (health.service.name()) }
            td class=(looks) { (status) }
            td {
                @if health.worked + health.failed == 0 { "No calls" }
                @else { (health.worked) " worked, " (health.failed) " failed" }
                @if let Some(failed) = health.last_failed { br; "Last failure at " (at(failed)) }
            }
        }
    }
}

/// The name in addresses, and the title.
type Named = (&'static str, &'static str);

/// The settings in their groups, which have a name and a title too.
const GROUPS: [(&str, &str, &[Named]); 4] = [
    ("access", "Access", &[("roles", "Who may use Dobby"), ("approvals", "Approvals")]),
    ("remembered", "Memory", &[("memory", "Channels Dobby remembers")]),
    (
        "posts",
        "Posts",
        &[
            ("digest", "Weekly digest"),
            ("late-events", "Late events"),
            ("relay", "Instagram messages"),
            ("welcome", "Welcome for new officers"),
        ],
    ),
    (
        "connections",
        "Notion and time zone",
        &[("notion", "Notes in Notion"), ("time-zone", "Time zone")],
    ),
];

/// The setting's name as in the list, and its title. `None` for anything else.
pub fn known_setting(what: &str) -> Option<Named> {
    GROUPS.iter().flat_map(|(_, _, settings)| *settings).copied().find(|(name, _)| *name == what)
}

/// How saving a setting went.
pub struct Notice<'a> {
    pub what: &'a str,
    pub text: &'a str,
    pub is_saved: bool,
}

/// One setting with its own button. It knows what the setting was when the page was made. Its address
/// ends with its name, so that the browser shows it again after saving.
fn setting(
    visitor: &Visitor,
    current: &Current,
    (to, title): (&str, &str),
    notice: Option<&Notice<'_>>,
) -> Markup {
    let name = format!("{to}-title");
    html! {
        section id=(to) {
            h3 id=(name) { (title) }
            @if let Some(notice) = notice.filter(|notice| notice.what == to) {
                p class={ "notice" @if notice.is_saved { " done" } } role="status" { (notice.text) }
            }
            @if to == "time-zone" && current.dashboard_gives_zone {
                p { (current.zone) ", as the officer dashboard says. Change it there." }
            } @else {
                form method="post" action={ "/settings/" (to) "#" (to) } aria-labelledby=(name) {
                    (key(visitor))
                    input type="hidden" name="was" value=(current.version(to));
                    (fields_of(current, to))
                    button { "Save" }
                }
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

pub fn settings(visitor: &Visitor, current: &Current, notice: Option<&Notice<'_>>) -> Markup {
    let refused = notice.filter(|notice| !notice.is_saved);
    let content = html! {
        @if let Some(notice) = refused {
            p class="notice" {
                @match known_setting(notice.what) {
                    // Whoever comes back from the dashboard is not at its box.
                    Some((name, title)) => { "Not saved: " a href={ "#" (name) } { (title) } "." }
                    None => (notice.text),
                }
            }
        }
        @if !current.discord_answers {
            p class="notice" {
                "Discord doesn't answer, so names are missing and little can be changed."
            }
        }
        @if current.nobody_may() { (nobody()) }
        nav class="jump" aria-label="Groups of settings" {
            @for (name, title, _) in GROUPS { a href={ "#" (name) } { (title) } }
        }
        @for (name, title, settings) in GROUPS {
            h2 class="group" id=(name) { (title) }
            @for one in settings { (setting(visitor, current, *one, notice)) }
        }
    };
    frame("Settings", Some((visitor, "/settings")), &content)
}

/// What can be chosen for one of the [`GROUPS`]' settings.
fn fields_of(current: &Current, what: &str) -> Markup {
    match what {
        "roles" => roles(current),
        "approvals" => html! {
            (channel_choice(
                current, "Ask here when a second officer has to approve something", current.approvals,
                "Where it was asked for, if only officers read it",
            ))
            p class="quiet" {
                "Best choose one: a second officer easily misses a request inside someone's thread, and \
                 elsewhere Dobby refuses to ask for approval. \
                 Drafts are shown there, so only a channel that just officers can read works."
            }
        },
        "memory" => memory(current),
        "digest" => digest(current),
        "late-events" => html! {
            (channel_choice(
                current, "Say here when something for an event is late", current.late_events, "Nowhere",
            ))
            p class="quiet" { "Only a channel that just officers can read works." }
        },
        "relay" => html! {
            (channel_choice(current, "Pass Instagram DMs on to", current.relay, "Off"))
            p class="quiet" {
                "Everyone who can read the channel sees what people outside the club write."
            }
        },
        "welcome" => welcome::form(&current.welcome, current.typed("welcome")),
        "notion" => notion(current),
        _ => time_zone(current),
    }
}

fn time_zone(current: &Current) -> Markup {
    let typed = current.typed("time-zone").map(|fields| fields.get("zone"));
    html! {
        label {
            "The club's time zone, such as America/Los_Angeles"
            input name="zone" value=(typed.unwrap_or(&current.zone)) required autocomplete="off";
        }
        p class="quiet" {
            "It has to be the same as the club's time zone in the officer dashboard. Otherwise \
             events at the edge of a week can be missing from the digest. A newer dashboard tells it to \
             Dobby, and this setting goes away."
        }
    }
}

fn notion(current: &Current) -> Markup {
    let address = current.notion_page.as_deref().map(notion_address);
    let typed = current.typed("notion").map(|fields| fields.get("page"));
    html! {
        label {
            "Link to the page that new notes go under"
            input name="page" value=[typed.or(address.as_deref())] autocomplete="off";
        }
        @if let Some(address) = &address {
            p { a href=(address) target="_blank" rel="noopener" { "Open it in Notion" } }
        }
        p class="quiet" {
            "In Notion, share the page with the club's integration, then choose Copy link. When you save, \
             Dobby tries to open it. Without a page, everyone has to name one for each note."
        }
    }
}

fn roles(current: &Current) -> Markup {
    let level = |role: &RoleId| current.policy.level(&[*role].into());
    html! {
        details open[current.nobody_may()] {
            summary { "What each level may do" }
            dl { @for (name, level) in LEVELS { dt { (name) } dd { (may(level)) } } }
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
        @if current.discord_answers && current.channels.ids().next().is_none() {
            p { "Dobby sees no channels on the server. Give it access to some in Discord." }
        }
        fieldset aria-labelledby="memory-title" {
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
        form method="post" action="/settings/memory#memory" {
            (key(visitor))
            input type="hidden" name="was" value=(current.version("memory"));
            input type="hidden" name="sure" value="yes";
            @for channel in ticked { input type="hidden" name="channel" value=(channel); }
            button class="danger" { "Turn off and delete" }
        }
        p { a href="/settings#memory" { "Keep them" } }
    };
    frame("Turn memory off?", Some((visitor, "/settings")), &content)
}

const ANNOUNCEMENT: &str =
    "We are recording this meeting, so that Dobby can write the notes. Is everyone OK with that?";

/// The recorder. Its script fills it with life; every text that people need before that is here.
pub fn recorder(
    key: &str,
    meeting: &str,
    draft: &NoteDraft,
    url: &str,
    model: &str,
    goes_on: bool,
) -> Markup {
    let content = html! {
        noscript { p class="notice" { "The recorder needs JavaScript." } }
        div id="recorder" data-key=(key) data-meeting=(meeting) data-goes-on=[goes_on.then_some("yes")] {
            section {
                h2 { (draft.title.expose()) }
                @if let Some(event) = &draft.event { p { "Event: " (event.name.expose()) } }
                @if !draft.attendees.is_empty() {
                    p { "There: " (draft.attendees.iter().map(|person| person.name.expose()).collect::<Vec<_>>().join(", ")) }
                }
                p class="quiet" { "Something wrong? Change it in the dashboard, also later." }
            }
            (before_recording(model, goes_on))
            (during_recording())
            (after_recording(url))
        }
        script src="/recorder.js" defer {}
    };
    frame("Record a meeting", None, &content)
}

fn before_recording(model: &str, goes_on: bool) -> Markup {
    html! {
        div id="before" {
            @if goes_on {
                p class="notice" {
                    "This recording is still open. Go on here if its tab was closed. What was said in between is \
                     missing, and the notes will say so."
                }
            }
            section {
                h2 { "1. Microphone" }
                p {
                    "Put the phone or computer in the middle of the table, with its microphone free. Plug it in: the \
                     screen has to stay on."
                }
                button id="test" class="plain" disabled { "Test the microphone" }
                p id="microphone-problem" class="notice" role="alert" hidden {}
                div id="level-test" hidden {
                    div id="choice" hidden { label { "Microphone" select id="microphone" {} } }
                    label { "What Dobby hears" meter id="test-level" min="0" max="1" {} }
                    p id="test-says" role="status" {}
                }
            }
            section {
                h2 { "2. Everyone's agreement" }
                p {
                    "Dobby turns the sound into text on its own machine and never stores the sound. On the way there, it \
                     can pass through Cloudflare. For the notes, the text goes to " (model) ". Dobby deletes the text after \
                     that, at the latest a day after the end of the recording."
                }
                label class="tick" { input type="checkbox" id="agreed"; "Everyone here agreed to be recorded" }
                p class="quiet" { "Dobby notes that you confirmed this, and when." }
            }
            p id="start-problem" role="status" {}
            @let start = if goes_on { "Go on recording" } else { "Start recording" };
            button id="start" data-says=(start) disabled { (start) }
        }
    }
}

fn during_recording() -> Markup {
    let say_it = format!(
        "Say it now, so that it is recorded: “{ANNOUNCEMENT}” Say it again when someone comes later."
    );
    html! {
        div id="during" hidden {
            section {
                h2 id="during-title" tabindex="-1" { "Recording" }
                p id="time" role="timer" aria-label="Recorded for" { "0:00:00" }
                label { "What Dobby hears" meter id="level" min="0" max="1" {} }
                p id="level-says" class="notice" role="status" hidden {}
                p id="connection" class="notice" role="status" hidden {}
                p id="catching-up" role="status" hidden {}
                p id="time-left" class="notice" role="status" hidden {}
                div id="deaf" class="notice" role="alert" hidden {
                    p { "Dobby hears nothing now: a call, the lock screen or another app took the microphone." }
                    button id="hear-again" { "Listen again" }
                }
                div class="buttons" {
                    button id="pause" class="plain" { "Pause" }
                    button id="stop" { "Stop" }
                }
            }
            p id="say-it" class="notice done" role="status" data-says=(say_it) { (say_it) }
            p { "Keep this screen open. When the phone is locked or another app is open, Dobby hears nothing." }
            p id="screen" class="notice" role="status" hidden {}
        }
    }
}

fn after_recording(url: &str) -> Markup {
    html! {
        div id="after" hidden {
            section {
                h2 id="after-title" tabindex="-1" { "The recording has ended" }
                p id="why" role="status" hidden {}
                p id="sending" role="status" {}
                button id="give-up" class="plain" hidden { "End without the rest" }
                div id="missing" hidden { h3 { "What is missing" } ul id="gaps" {} }
                p id="to-draft" hidden { a href=(url) { "Open the draft in the dashboard" } }
            }
        }
    }
}
