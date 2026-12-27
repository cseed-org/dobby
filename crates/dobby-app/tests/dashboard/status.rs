//! What Dobby tells the dashboard every minute, and what it makes of the answer.

use super::World;
use dobby_app::{
    app::{DEFAULT_TIME_ZONE, TIME_ZONE},
    dashboard::status::{KNOWN, Known, OFFICERS_CHECK, Refusal, Reporter, tell},
};
use dobby_core::{
    ErrorKind,
    ports::dashboard::{BotAnswer, Check, KeyInfo, Told},
};
use dobby_store::Setting;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::watch;

const MINUTE: Duration = Duration::from_secs(60);
const LATER: Duration = Duration::from_secs(180);
const MUCH_LATER: Duration = Duration::from_secs(600);

/// Lets Dobby tell the dashboard once, as after a start, and returns how long it then waits.
async fn once(world: &World) -> Duration {
    Reporter::new("1.0.0", world.test.app.now()).once(&world.test.app).await
}

fn count(world: &World) -> usize {
    world.test.dashboard.edit(|state| state.statuses.len())
}

async fn known(world: &World) -> Known {
    world.test.app.services.store.settings().get(&KNOWN).await.unwrap().unwrap_or_default()
}

fn answers(world: &World, told: Told) {
    world.test.dashboard.edit(|state| state.told = Some(told));
}

fn heard(features: &[&str], zone: &str, ends: Option<&str>) -> Told {
    Told::Heard(BotAnswer {
        features: features.iter().map(|word| (*word).to_owned()).collect(),
        club_time_zone: Some(zone.into()),
        key: Some(KeyInfo { expires_at: ends.map(|end| end.parse().unwrap()) }),
    })
}

#[tokio::test]
async fn it_tells_at_the_start_how_it_is_and_ends_with_dobby() {
    let world = World::new().await;
    let (stop, stopping) = watch::channel(false);
    let end = async {
        while count(&world) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        stop.send_replace(true);
    };
    let both = async { tokio::join!(tell(&world.test.app, "1.0.0", stopping), end) };
    tokio::time::timeout(MINUTE / 2, both).await.unwrap();
    let statuses = world.test.dashboard.edit(|state| state.statuses.clone());
    let [status] = &statuses[..] else { panic!("{statuses:?}") };
    assert_eq!((status.version.as_str(), status.practice_mode), ("1.0.0", None));
    assert_eq!(status.started_at.to_string(), "2026-12-26T12:00:00Z");
    // The rest isn't known yet. Nobody asked the model only for this.
    assert_eq!(status.checks, [Check { name: "database", ok: true }]);
    assert!(world.test.model.edit(|state| state.requests.is_empty()));
}

#[tokio::test]
async fn a_failure_waits_for_the_next_minute_and_a_refusal_longer() {
    let world = World::new().await;
    for (told, pause) in [
        (heard(&["dobby"], "UTC", None), MINUTE),
        (Told::TooOld, LATER),
        (Told::KeyRefused, LATER),
        (Told::NotOnlyDobbys, LATER),
        (Told::StoppedAtTheDoor, LATER),
    ] {
        answers(&world, told.clone());
        assert_eq!(once(&world).await, pause, "{told:?}");
    }
    for (kind, pause) in [
        (ErrorKind::Unavailable, MINUTE),
        (ErrorKind::Timeout, MINUTE),
        (ErrorKind::RateLimited, MINUTE),
        (ErrorKind::InvalidInput, LATER),
        (ErrorKind::NotConfigured, LATER),
    ] {
        world.test.dashboard.fail_next(kind);
        assert_eq!(once(&world).await, pause, "{kind:?}");
    }
}

#[tokio::test]
async fn only_the_third_refusal_in_a_row_makes_it_wait_long() {
    let world = World::new().await;
    let mut reporter = Reporter::new("1.0.0", world.test.app.now());
    let ok = heard(&["dobby"], "UTC", None);
    for (told, pause) in [
        (Told::TooOld, LATER),
        (Told::KeyRefused, LATER),
        (ok.clone(), MINUTE),
        (Told::TooOld, LATER),
        (Told::TooOld, LATER),
        (Told::StoppedAtTheDoor, MUCH_LATER),
        (Told::TooOld, MUCH_LATER),
        (ok, MINUTE),
        (Told::TooOld, LATER),
    ] {
        answers(&world, told.clone());
        assert_eq!(reporter.once(&world.test.app).await, pause, "{told:?}");
    }
}

#[tokio::test]
async fn without_a_dashboard_nobody_is_told_and_nothing_is_called_broken() {
    let world = World::new().await;
    world.test.dashboard.edit(|state| state.is_missing = true);
    let (_stop, stopping) = watch::channel(false);
    let telling = tell(&world.test.app, "1.0.0", stopping);
    tokio::time::timeout(MINUTE / 2, telling).await.unwrap();
    assert_eq!(count(&world), 0);
}

#[tokio::test]
async fn what_another_version_kept_never_stands_in_the_way() {
    let world = World::new().await;
    let store = &world.test.app.services.store;
    let settings = store.settings();
    let kept: Setting<Value> = Setting::new("dashboard_known");
    // Without what came later, and with what this version doesn't know.
    let older = json!({"gives_time_zone": true, "later": 1});
    settings.set(&kept, &older, None, world.test.app.now()).await.unwrap();
    let known = Known { gives_time_zone: true, ..Known::default() };
    assert_eq!(Known::read(store).await.unwrap(), known);

    let newer = json!({"gives_time_zone": true, "refusal": "SomethingNew"});
    settings.set(&kept, &newer, None, world.test.app.now()).await.unwrap();
    assert_eq!(Known::read(store).await.unwrap(), Known::default());
    world.test.app.need_from_dashboard(OFFICERS_CHECK).await.unwrap();
    answers(&world, heard(&["dobby"], "UTC", None));
    assert_eq!(once(&world).await, MINUTE);
    assert_eq!(settings.get(&KNOWN).await.unwrap().unwrap().features.unwrap(), ["dobby"]);
}

#[tokio::test]
async fn it_says_which_parts_work_once_they_were_used() {
    let world = World::new().await;
    let mut reporter = Reporter::new("1.0.0", world.test.app.now());
    let checks = async |reporter: &mut Reporter| {
        reporter.once(&world.test.app).await;
        let status = world.test.dashboard.edit(|state| state.statuses.pop().unwrap());
        status.checks.iter().map(|check| (check.name, check.ok)).collect::<Vec<_>>()
    };
    world.later(6).await;
    assert_eq!(checks(&mut reporter).await, [("database", true), ("feed", true)]);
    for _ in 0..3 {
        world.test.dashboard.edit(|state| state.fail_changes = true);
        world.later(6).await;
    }
    assert_eq!(checks(&mut reporter).await, [("database", true), ("feed", false)]);
    world.test.dashboard.edit(|state| state.fail_changes = false);
    world.later(6).await;
    assert_eq!(checks(&mut reporter).await, [("database", true), ("feed", true)]);
}

#[tokio::test]
async fn the_clubs_time_zone_is_the_dashboards_and_stays_while_it_is_away() {
    let world = World::new().await;
    let settings = world.test.app.services.store.settings();
    let zone = async || settings.get(&TIME_ZONE).await.unwrap();
    answers(&world, Told::TooOld);
    once(&world).await;
    assert_eq!((zone().await, known(&world).await.gives_time_zone), (None, false));

    answers(&world, heard(&["dobby"], "Europe/Vienna", None));
    once(&world).await;
    assert_eq!(zone().await.as_deref(), Some("Europe/Vienna"));
    let log = world.test.app.services.store.audit().latest(1).await.unwrap();
    assert_eq!((log[0].subject.as_str(), log[0].actor), ("time_zone", None));

    // One that Dobby doesn't know changes nothing, and then an admin can choose one.
    answers(&world, heard(&["dobby"], "Mars/Base", None));
    once(&world).await;
    assert!(!known(&world).await.gives_time_zone);
    answers(&world, heard(&["dobby"], "Europe/Vienna", None));
    once(&world).await;
    answers(&world, Told::KeyRefused);
    once(&world).await;
    assert_eq!(zone().await.as_deref(), Some("Europe/Vienna"));
    assert!(known(&world).await.gives_time_zone);

    answers(&world, heard(&["dobby"], DEFAULT_TIME_ZONE, None));
    once(&world).await;
    assert_eq!(zone().await.as_deref(), Some(DEFAULT_TIME_ZONE));
}

#[tokio::test]
async fn whoever_needs_what_the_dashboard_lacks_hears_that_it_is_too_old() {
    let world = World::new().await;
    let app = &world.test.app;
    app.need_from_dashboard(OFFICERS_CHECK).await.unwrap();
    // It doesn't say, so Dobby tries.
    answers(&world, Told::TooOld);
    once(&world).await;
    app.need_from_dashboard(OFFICERS_CHECK).await.unwrap();

    answers(&world, heard(&["dobby"], "UTC", None));
    once(&world).await;
    let error = app.need_from_dashboard(OFFICERS_CHECK).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotConfigured);
    assert!(error.user_text().contains("needs a newer version of the officer dashboard"));

    answers(&world, heard(&["dobby", OFFICERS_CHECK], "UTC", None));
    once(&world).await;
    app.need_from_dashboard(OFFICERS_CHECK).await.unwrap();
}

#[tokio::test]
async fn a_refused_key_is_noted_until_another_one_works() {
    let world = World::new().await;
    let ends = Some("2027-01-20T08:00:00Z");
    answers(&world, heard(&["dobby"], "UTC", ends));
    once(&world).await;
    let before = known(&world).await;
    let now = world.test.app.now();
    assert_eq!(before.ends_soon(now).map(|end| end.to_string()).as_deref(), ends);
    assert_eq!(before.refusal, None);

    for (told, by) in [
        (Told::StoppedAtTheDoor, Refusal::CloudflareAccess),
        (Told::NotOnlyDobbys, Refusal::NotOnlyDobbys),
        (Told::KeyRefused, Refusal::Dashboard),
    ] {
        answers(&world, told);
        once(&world).await;
        let now = known(&world).await;
        assert_eq!(now, Known { refusal: Some(by), ..before.clone() }, "the rest stays");
    }
    // No answer says nothing about the key.
    world.test.dashboard.fail_next(ErrorKind::Unavailable);
    once(&world).await;
    assert!(known(&world).await.refusal.is_some());

    answers(&world, heard(&["dobby"], "UTC", Some("2027-01-26T12:00:00Z")));
    once(&world).await;
    let after = known(&world).await;
    assert_eq!((after.refusal, after.ends_soon(now)), (None, None), "31 days are enough");
}

#[tokio::test]
async fn words_that_are_none_are_left_out() {
    let world = World::new().await;
    let long = "x".repeat(41);
    answers(&world, heard(&["dobby", "two words", "", "Ärger", &long, "later-1"], "UTC", None));
    once(&world).await;
    assert_eq!(known(&world).await.features.unwrap(), ["dobby", "later-1"]);
}

#[tokio::test]
async fn what_could_not_be_saved_is_saved_the_next_time() {
    let world = World::new().await;
    answers(&world, heard(&["dobby"], "Europe/Vienna", None));
    world.test.app.services.store.fail_writes(1);
    assert_eq!(once(&world).await, MINUTE);
    assert_eq!(known(&world).await, Known::default());
    once(&world).await;
    assert!(known(&world).await.gives_time_zone);
}
