//! The real program with a made-up club, for the browsers to look at. The tests themselves are in the
//! `.spec.js` files beside this one, and `club.js` starts this and talks to it.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::print_stdout)]

use dobby_app::{
    app::{ACCESS_POLICY, TIME_ZONE},
    connectors::documents::NOTION_PARENT,
};
use dobby_core::{access::AccessPolicy, ids::UserId, ports::connectors::Service};
use dobby_store::Store;
use dobby_testkit::Simulation;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use std::io::BufRead;

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("club.js sets {name}"))
}

/// A line of its own, because the test harness writes too.
fn tell(what: &serde_json::Value) {
    println!("\n{what}");
}

/// More changes than the audit log shows at once.
async fn change_settings(store: &Store, by: [UserId; 2], start: Timestamp) {
    let page = "0123456789abcdef0123456789abcdef".to_owned();
    let settings = store.settings();
    settings.set(&NOTION_PARENT, &page, Some(by[0]), start).await.unwrap();
    for minute in 1..60 {
        let zone = if minute % 2 == 0 { "America/Argentina/ComodRivadavia" } else { "UTC" };
        let at = start + SignedDuration::from_mins(minute);
        let by = by[usize::from(minute % 3 == 0)];
        settings.set(&TIME_ZONE, &zone.to_owned(), Some(by), at).await.unwrap();
    }
}

#[test]
#[ignore = "it waits for a browser: see docs/testing.md"]
fn club() {
    let settings = format!(
        "[site]\nurl = '{}'\n[dashboard]\nurl = '{}'\nsign_in_key = '{}'\n",
        setting("CLUB_SITE"),
        setting("CLUB_DASHBOARD"),
        setting("CLUB_KEY"),
    );
    // As right after the installation: no role chosen, and nothing on the server yet.
    let is_new = setting("CLUB_KIND") == "new";
    let club = Simulation::with(env!("CARGO_BIN_EXE_dobby"), &settings);
    let start: Timestamp = Simulation::START.parse().unwrap();
    let (admin, left) = (club.officer("Sam Sample"), club.officer("Someone who left"));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let store = Store::open(&club.dobby.database()).unwrap();
        if is_new {
            let nobody = AccessPolicy::default();
            store.settings().set(&ACCESS_POLICY, &nobody, None, start).await.unwrap();
        } else {
            change_settings(&store, [admin, left], start - SignedDuration::from_hours(48)).await;
            for (service, worked) in [(Service::Notion, true), (Service::Notion, false)] {
                store.connector_health().count(service, worked, start).await.unwrap();
            }
        }
    });
    let mut channels = json!({});
    if !is_new {
        club.discord.leave(left);
        club.discord.role("People-who-help-at-the-annual-spring-hackathon-and-its-afterparty");
        for name in [
            "general",
            "a-channel-whose-name-is-as-long-as-discord-allows-because-someone-thought-that-this-was-funny-okay",
            "projects",
            "help",
        ] {
            channels[name] = json!(club.discord.channel(name));
        }
        for number in 1..=30 {
            club.discord.channel(&format!("team-{number}"));
        }
        channels["officers"] = json!(club.officers_channel("officers"));
    }

    let Simulation { discord, model, mut dobby, .. } = club;
    dobby.start();
    discord.wait_until_connected();
    tell(&json!({"address": dobby.address(), "admin": admin, "channels": channels}));

    let mut discord = Some(discord);
    // It ends with whoever started it.
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        match line.split_once(' ') {
            Some(("time", time)) => {
                if let Some(discord) = &discord {
                    discord.set_time(time);
                }
                dobby.set_time(time);
            }
            // For good: nothing listens there any more.
            _ if line == "discord-goes" => discord = None,
            _ => panic!("club.js asked for {line}"),
        }
        tell(&json!({"now": "done"}));
    }
    drop(model);
}
