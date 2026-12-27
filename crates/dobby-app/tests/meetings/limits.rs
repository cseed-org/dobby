//! Long meetings, a slow model, and people who go on changing what they wrote.

use super::{
    HERE,
    notes::{LAWN, ROOM, end, found, held, is_waiting, item, last, requests, say, written},
    world,
};
use async_trait::async_trait;
use dobby_app::{
    App, Registry, Services,
    jobs::{JobRunner, Runner},
    meetings,
};
use dobby_core::{
    Result,
    ports::model::{Model, ModelReply, ModelRequest},
};
use dobby_testkit::{TestApp, fakes::FakeModel};
use jiff::SignedDuration;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

/// So long that no other request begins in the same run.
const SLOW: Duration = Duration::from_secs(130);
/// Longer than a run may take, and shorter than its runner waits.
const HANGS: Duration = Duration::from_secs(280);

/// Does something before each answer, which then takes as long as that says.
struct Slow<F> {
    model: Arc<FakeModel>,
    before: F,
}

#[async_trait]
impl<F: Fn() -> Duration + Send + Sync> Model for Slow<F> {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        let takes = (self.before)();
        if !takes.is_zero() {
            // Time stands still only for this step. Otherwise it would run ahead whenever everything
            // waits for the database.
            tokio::time::pause();
            tokio::time::advance(takes).await;
            tokio::time::resume();
        }
        if takes >= HANGS {
            std::future::pending::<()>().await;
        }
        self.model.complete(request).await
    }
}

fn with_model(test: &TestApp, before: impl Fn() -> Duration + Send + Sync + 'static) -> Arc<App> {
    let model = Arc::new(Slow { model: Arc::clone(&test.model), before });
    let services = Services { model, ..test.app.services.clone() };
    Arc::new(App::new(services, Registry::new(&meetings::features()).unwrap()))
}

async fn write_after(app: &Arc<App>, test: &TestApp, minutes: i64) {
    test.clock.advance(SignedDuration::from_mins(minutes));
    let model = JobRunner::new(Runner::Model, Duration::ZERO).unwrap();
    while model.tick(app).await.unwrap() {}
}

#[tokio::test]
async fn a_slow_model_is_asked_in_more_than_one_run_and_never_twice_for_the_same() {
    let test = world().await;
    // Two requests are needed to read this.
    let talk = "hello ".repeat(2000);
    held(&test, None, &[("Sam", LAWN), ("Robin", &talk), ("Sam", &talk)]).await;
    end(&test).await;
    let app = with_model(&test, || SLOW);
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    found(&test, &[]);
    written(&test, "", &[(1, "The mixer is on the lawn")]);
    for asked in 1..=2 {
        write_after(&app, &test, 1).await;
        assert_eq!(requests(&test).len(), asked);
        assert!(is_waiting(&test).await);
    }
    write_after(&app, &test, 1).await;
    assert_eq!(requests(&test).len(), 3);
    assert!(!is_waiting(&test).await);
    assert!(last(&test).ends_with("- The mixer is on the lawn"), "{}", last(&test));
}

#[tokio::test]
async fn a_model_that_never_answers_is_asked_again_later() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let asked = AtomicU32::new(0);
    let app = with_model(&test, move || {
        if asked.fetch_add(1, Ordering::Relaxed) == 0 { HANGS } else { Duration::ZERO }
    });
    found(&test, &[]);
    write_after(&app, &test, 0).await;
    assert!(requests(&test).is_empty() && is_waiting(&test).await);
    write_after(&app, &test, 5).await;
    assert!(!is_waiting(&test).await);
}

#[tokio::test]
async fn whoever_goes_on_changing_a_message_makes_it_wait_for_longer() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let (discord, edits) = (Arc::clone(&test.discord), AtomicU32::new(0));
    let app = with_model(&test, move || {
        let edit = edits.fetch_add(1, Ordering::Relaxed);
        if edit < 6 {
            discord.edit(|state| {
                state.posted.last_mut().unwrap().content = format!("{LAWN}, edit {edit}").into();
            });
        }
        Duration::ZERO
    });
    for _ in 0..4 {
        found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
        written(&test, "", &[(1, "The mixer is on the lawn")]);
    }
    for asked in [2, 4, 6, 6] {
        write_after(&app, &test, 1).await;
        assert_eq!(requests(&test).len(), asked);
        assert!(is_waiting(&test).await);
    }
    write_after(&app, &test, 5).await;
    assert_eq!(requests(&test).len(), 8);
    assert!(!is_waiting(&test).await);
}

#[tokio::test]
async fn notes_wait_for_a_channel_that_can_be_read_but_not_for_the_list_of_events() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let app = with_model(&test, || Duration::ZERO);
    test.discord.edit(|state| state.unreadable.insert(HERE.id));
    write_after(&app, &test, 0).await;
    assert!(requests(&test).is_empty() && is_waiting(&test).await);
    test.discord.edit(|state| state.unreadable.remove(&HERE.id));
    test.dashboard.edit(|state| state.officers.clear());
    found(&test, &[item("decision", "decided", "It is on the lawn", Some("mixer"), 1, LAWN)]);
    written(&test, "", &[(1, "The mixer is on the lawn")]);
    write_after(&app, &test, 5).await;
    assert!(!is_waiting(&test).await);
    assert!(last(&test).contains("__mixer__"), "what people called it: {}", last(&test));
}

#[tokio::test]
async fn after_1500_messages_the_rest_is_missing_and_the_notes_say_so() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN), ("Bot", "a bot talks")]).await;
    test.discord.edit(|state| state.posted.last_mut().unwrap().author_is_bot = true);
    // Pictures without words count as messages too.
    for id in 3..1502 {
        say(&test, id, "Robin", "");
    }
    say(&test, 1502, "Robin", ROOM);
    end(&test).await;
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    written(&test, "", &[(1, "The mixer is on the lawn")]);
    write_after(&with_model(&test, || Duration::ZERO), &test, 0).await;
    let asked = requests(&test).concat();
    assert!(asked.contains(LAWN) && !asked.contains("a bot talks") && !asked.contains(ROOM));
    assert!(last(&test).contains("too long for Dobby"), "{}", last(&test));
}

fn cut_off(test: &TestApp) {
    let reply = ModelReply { cut_off: true, ..ModelReply::default() };
    test.model.edit(|state| state.replies.push_back(reply));
}

#[tokio::test]
async fn a_part_with_too_much_in_it_is_read_in_halves() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN), ("Robin", ROOM)]).await;
    end(&test).await;
    cut_off(&test);
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    found(&test, &[item("task", "decided", "Book the room", None, 1, ROOM)]);
    written(&test, "", &[(1, "It is on the lawn"), (2, "Book the room")]);
    write_after(&with_model(&test, || Duration::ZERO), &test, 0).await;
    let asked = requests(&test);
    assert_eq!(asked.len(), 4);
    assert!(asked[0].contains(LAWN) && asked[0].contains(ROOM));
    assert!(asked[1].contains(LAWN) && !asked[1].contains(ROOM));
    assert!(!asked[2].contains(LAWN) && asked[2].contains(ROOM));
    let text = last(&test);
    assert!(text.contains("- It is on the lawn") && text.ends_with("- Book the room"), "{text}");
}

#[tokio::test]
async fn a_half_with_too_much_in_it_is_missing_and_costs_no_other_part() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN), ("Robin", ROOM)]).await;
    end(&test).await;
    cut_off(&test);
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    cut_off(&test);
    written(&test, "", &[(1, "It is on the lawn")]);
    write_after(&with_model(&test, || Duration::ZERO), &test, 0).await;
    assert_eq!(requests(&test).len(), 4);
    let text = last(&test);
    assert!(text.contains("- It is on the lawn"), "{text}");
    assert!(text.contains("too much for Dobby: what was said from"), "{text}");
    assert!(!is_waiting(&test).await);

    // Nothing could be read: that is not the same as nothing decided.
    held(&test, None, &[]).await;
    say(&test, 50, "Sam", LAWN);
    end(&test).await;
    cut_off(&test);
    write_after(&with_model(&test, || Duration::ZERO), &test, 0).await;
    let text = last(&test);
    assert!(text.contains("too much for Dobby") && !text.contains("nothing was decided"), "{text}");
}
