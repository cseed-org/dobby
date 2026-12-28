//! Long meetings, a slow model, and people who go on changing what they wrote.

use super::{
    HERE,
    notes::{
        LAWN, ROOM, dms, end, filed, found, held, is_waiting, item, requests, say, world, written,
    },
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

pub fn with_model(
    test: &TestApp,
    before: impl Fn() -> Duration + Send + Sync + 'static,
) -> Arc<App> {
    let model = Arc::new(Slow { model: Arc::clone(&test.model), before });
    let services = Services { model, ..test.app.services.clone() };
    Arc::new(App::new(services, Registry::new(&meetings::features()).unwrap()))
}

pub async fn write_after(app: &Arc<App>, test: &TestApp, minutes: i64) {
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
    assert_eq!(filed(&test), ["", "[] decision: The mixer is on the lawn"]);
}

#[tokio::test]
async fn a_model_that_does_not_answer_in_time_is_asked_again() {
    // Soon after the meeting it may be starting, and must not fall asleep again.
    for (since, again) in [(0, 1), (20, 5)] {
        hangs_once(since, again).await;
    }
}

async fn hangs_once(since: i64, again: i64) {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let asked = AtomicU32::new(0);
    let app = with_model(&test, move || {
        if asked.fetch_add(1, Ordering::Relaxed) == 0 { HANGS } else { Duration::ZERO }
    });
    found(&test, &[]);
    write_after(&app, &test, since).await;
    assert!(requests(&test).is_empty() && is_waiting(&test).await);
    if again > 1 {
        write_after(&app, &test, again - 1).await;
        assert!(requests(&test).is_empty());
        write_after(&app, &test, 1).await;
    } else {
        write_after(&app, &test, again).await;
    }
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
async fn notes_wait_for_a_channel_that_can_be_read() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let app = with_model(&test, || Duration::ZERO);
    test.discord.edit(|state| state.unreadable.insert(HERE.id));
    write_after(&app, &test, 0).await;
    assert!(requests(&test).is_empty() && is_waiting(&test).await);
    test.discord.edit(|state| state.unreadable.remove(&HERE.id));
    found(&test, &[item("decision", "decided", "It is on the lawn", Some("mixer"), 1, LAWN)]);
    written(&test, "", &[(1, "The mixer is on the lawn")]);
    write_after(&app, &test, 5).await;
    assert!(!is_waiting(&test).await);
    // There are two mixers, so it is linked to neither.
    assert_eq!(filed(&test)[1], "[] decision: The mixer is on the lawn");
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
    let filed = filed(&test);
    assert!(filed.last().unwrap().contains("too long for Dobby"), "{filed:?}");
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
    assert_eq!(filed(&test), ["", "[] decision: It is on the lawn", "[] task: Book the room"]);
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
    let notes = filed(&test);
    assert_eq!(notes[1], "[] decision: It is on the lawn");
    assert!(notes[2].starts_with("This was too much for Dobby: what was said from"), "{notes:?}");
    assert!(!is_waiting(&test).await);

    // Nothing could be read: that is not the same as nothing decided.
    held(&test, None, &[]).await;
    say(&test, 50, "Sam", LAWN);
    end(&test).await;
    cut_off(&test);
    write_after(&with_model(&test, || Duration::ZERO), &test, 0).await;
    let notes = filed(&test);
    assert!(notes.len() == 2 && notes[1].starts_with("This was too much for Dobby"), "{notes:?}");
    assert!(dms(&test).last().unwrap().starts_with("**Your draft is ready.**"), "{:?}", dms(&test));
}

#[tokio::test]
async fn sixteen_full_parts_end_in_short_notes() {
    let test = world().await;
    // Ten of these fit in one request.
    let text = "word ".repeat(300);
    held(&test, None, &vec![("Sam", &*text); 160]).await;
    end(&test).await;
    let letter = |number: u8| char::from(b'a' + number);
    for part in 0..16 {
        let one = |number: u8| {
            let kind = if number.is_multiple_of(2) { "decision" } else { "point" };
            let text = format!("Plan {}{} {}", letter(part), letter(number), "is good ".repeat(12));
            item(kind, "decided", &text, None, 1, "word word word")
        };
        found(&test, &(0..20).map(one).collect::<Vec<_>>());
    }
    written(&test, "", &[(1, "Plan aa is good")]);
    write_after(&with_model(&test, || Duration::ZERO), &test, 0).await;
    let asked = requests(&test);
    assert_eq!(asked.len(), 17);
    let size = asked[16].chars().count();
    assert!((10_000..17_000).contains(&size), "{size}");
    assert!(asked[16].contains("decided decision") && !asked[16].contains("decided point"));
    let left = "Left out to keep the notes short, the least certain first: 159.";
    assert_eq!(filed(&test), ["", "[] decision: Plan aa is good", left]);
}

#[tokio::test]
async fn an_edit_costs_only_the_parts_from_there_on() {
    let test = world().await;
    let talk = "hello ".repeat(2000);
    held(&test, None, &[("Sam", LAWN), ("Robin", &talk), ("Sam", &talk), ("Robin", ROOM)]).await;
    end(&test).await;
    let (discord, asked) = (Arc::clone(&test.discord), AtomicU32::new(0));
    let app = with_model(&test, move || {
        // While the notes are written.
        if asked.fetch_add(1, Ordering::Relaxed) == 2 {
            discord.edit(|state| {
                let said = state.posted.iter_mut().find(|it| it.content.expose() == ROOM).unwrap();
                said.content = "I will book the hall by Friday".into();
            });
        }
        Duration::ZERO
    });
    found(&test, &[item("decision", "decided", "The mixer is on the lawn", None, 1, LAWN)]);
    found(&test, &[item("task", "decided", "Book the room", None, 2, ROOM)]);
    written(&test, "", &[(1, "The mixer is on the lawn"), (2, "Book the room")]);
    write_after(&app, &test, 0).await;
    assert!(is_waiting(&test).await);
    let hall = "I will book the hall by Friday";
    found(&test, &[item("task", "decided", "Book the hall", None, 2, hall)]);
    written(&test, "", &[(1, "The mixer is on the lawn"), (2, "Book the hall")]);
    write_after(&app, &test, 1).await;
    let asked = requests(&test);
    assert_eq!(asked.len(), 5);
    assert!(!asked[3].contains(LAWN) && asked[3].contains(hall));
    let lawn = "[] decision: The mixer is on the lawn";
    assert_eq!(filed(&test), ["", lawn, "[] task: Book the hall"]);
}
