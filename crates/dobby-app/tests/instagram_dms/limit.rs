//! At most so many new threads an hour, and nothing is lost while the others wait.

use super::*;
use dobby_app::{App, Registry};
use std::sync::Arc;

#[tokio::test]
async fn what_a_run_did_not_reach_is_passed_on_by_the_next_one() {
    let world = world().await;
    let entry = |n: u32| conversation(&format!("c{n}"), &format!("12:00:{n:02}"));
    let page = |from: u32, to: u32| (from..=to).rev().map(entry).collect::<Vec<_>>();
    let messages = |n: u32| {
        let time = format!("12:00:{n:02}");
        list(vec![dm(&format!("m{n}"), &time, &format!("p{n}"), &format!("Hello {n}."))])
    };
    let mut first = list(page(6, 25));
    first["paging"] = json!({"next": "more", "cursors": {"after": "two"}});
    // Instagram stops answering after ten of the 25.
    let mut answers = vec![first, list(page(1, 5)), account()];
    answers.extend((1..=10).map(messages));
    world.poll(answers).await;
    let mut answers = vec![list(page(6, 25)), account()];
    answers.extend((11..=20).map(messages));
    world.poll(answers).await;
    // Twenty have a thread, which is enough for an hour.
    world.an_hour_later().await;
    let mut answers = vec![list(page(6, 25)), account()];
    answers.extend((21..=25).map(messages));
    world.poll(answers).await;
    for n in 1..=25 {
        assert_eq!(world.shown(&format!("Hello {n}.")), 1, "{n}");
    }
}

/// Conversation `n`, its time and its only message.
fn first_dm(n: u32) -> (Value, Value) {
    let time = format!("12:00:{n:02}");
    let hello = dm(&format!("m{n}"), &time, &format!("p{n}"), &format!("Hello {n}."));
    (conversation(&format!("c{n}"), &time), list(vec![hello]))
}

const WAITS: &str = "wait for a thread here";

#[tokio::test]
async fn many_new_people_get_their_threads_later_and_the_others_go_on() {
    let world = world().await;
    let inbox = |to: u32| list((1..=to).rev().map(|n| first_dm(n).0).collect());
    let mut answers = vec![inbox(23), account()];
    answers.extend((1..=20).map(|n| first_dm(n).1));
    world.poll(answers).await;
    assert_eq!((world.threads().len(), world.shown(WAITS)), (20, 1));
    let line = world.posts().pop().unwrap();
    assert_eq!(line.0, RELAY, "in the channel itself");

    assert!(line.1.starts_with("3 conversations on Instagram"), "{}", line.1);

    // Someone with an open thread goes on. Someone new waits, and so does one whose thread was closed.
    let thread = |n: u32| {
        let hello = format!("Hello {n}.");
        world.posts().iter().find(|(_, text)| text.contains(&hello)).unwrap().0
    };
    world.close(thread(2), TestApp::OFFICER, &[TestApp::OFFICER_ROLE]).await;
    let again = |n: u32| {
        let (author, text) = (format!("p{n}"), format!("Me again {n}."));
        let first = dm(&format!("m{n}"), &format!("12:00:{n:02}"), &author, "Hello");
        list(vec![dm(&format!("m9{n}"), "12:03:20", &author, &text), first])
    };
    let news = ["c24", "c2", "c1"].map(|id| conversation(id, "12:03:20"));
    world.poll(vec![list(news.into()), account(), again(1)]).await;
    assert_eq!((world.shown("Me again 1."), world.shown("Me again 2.")), (1, 0));
    assert_eq!((world.threads().len(), world.shown(WAITS)), (20, 1), "once is enough");

    // Later all that waited have their turn, in order, though Instagram lists them no more.
    world.an_hour_later().await;
    let mut answers = vec![list(vec![]), account()];
    answers.extend((21..=23).map(|n| first_dm(n).1));
    answers.push(again(2));
    answers.push(list(vec![dm("m24", "12:03:20", "p24", "Hello 24.")]));
    world.poll(answers).await;
    for n in 1..=24 {
        assert_eq!(world.shown(&format!("Hello {n}.")), 1, "{n}");
    }
    assert_eq!(world.shown("Me again 2."), 1);
    assert_eq!((world.threads().len(), world.shown(WAITS)), (25, 1));
    // Nothing waits any more, so Instagram is only asked for news.
    let before = world.test.connectors.edit(|state| state.calls.len());
    world.poll(vec![list(vec![])]).await;
    assert_eq!(world.test.connectors.edit(|state| state.calls.len()), before + 1);
}

#[tokio::test]
async fn the_channel_is_told_that_more_waits_even_if_discord_failed_first() {
    let world = world().await;
    let mut answers = vec![list((1..=20).rev().map(|n| first_dm(n).0).collect()), account()];
    answers.extend((1..=20).map(|n| first_dm(n).1));
    world.poll(answers).await;
    assert_eq!((world.threads().len(), world.shown(WAITS)), (20, 0), "nothing waits");
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    world.poll(vec![list(vec![first_dm(21).0])]).await;
    let waits = "One conversation on Instagram waits";
    assert_eq!(world.shown(waits), 0);
    world.poll(vec![list(vec![])]).await;
    assert_eq!(world.shown(waits), 1);
}

#[tokio::test]
async fn more_than_dobby_can_list_is_not_dropped_in_silence() {
    let world = world().await;
    let page = |page: u32| {
        let mut list =
            list((0..20).map(|n| conversation(&format!("p{page}-{n}"), "12:01:00")).collect());
        list["paging"] = json!({"next": "more", "cursors": {"after": "next"}});
        list
    };
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    let more = "More than 100 conversations on Instagram have news at once";
    world.poll((1..=5).map(page).collect()).await;
    assert_eq!(world.shown(more), 0);
    // Nothing was noted, so the next run comes to the same end.
    world.poll((1..=5).map(page).collect()).await;
    assert_eq!((world.shown(more), world.shown("also in threads that exist")), (1, 1));
}

#[tokio::test]
async fn missing_messages_are_told_also_right_after_the_other_line() {
    let world = world().await;
    let mut answers = vec![list((1..=23).rev().map(|n| first_dm(n).0).collect()), account()];
    answers.extend((1..=20).map(|n| first_dm(n).1));
    world.poll(answers).await;
    let more = "More than 100 conversations on Instagram have news at once";
    assert_eq!((world.shown(WAITS), world.shown(more)), (1, 0));
    // Two floods of new people within the same hour.
    for flood in 1..=2 {
        let page = |page: u32| {
            let id = |n: u32| format!("f{flood}-{page}-{n}");
            let mut list = list((0..20).map(|n| conversation(&id(n), "12:03:00")).collect());
            list["paging"] = json!({"next": "more", "cursors": {"after": "next"}});
            list
        };
        world.poll((1..=5).map(page).collect()).await;
        assert_eq!((world.shown(WAITS), world.shown(more)), (1, 1), "flood {flood}");
    }
}

#[tokio::test]
async fn the_threads_of_a_run_count_in_that_run() {
    let world = world().await;
    // A real clock moves on while Dobby works.
    world.test.clock.move_when_read(SignedDuration::from_millis(1));
    let mut answers = vec![list((1..=23).rev().map(|n| first_dm(n).0).collect()), account()];
    answers.extend((1..=23).map(|n| first_dm(n).1));
    world.poll(answers).await;
    assert_eq!((world.threads().len(), world.shown(WAITS)), (20, 1));
}

#[tokio::test]
async fn news_in_a_thread_is_not_lost_behind_many_newer_ones() {
    let (world, thread) = World::with_thread().await;
    let newer = || {
        let mut page = list(
            (10..30).rev().map(|n| conversation(&format!("c{n}"), &format!("12:02:{n}"))).collect(),
        );
        page["paging"] = json!({"next": "more", "cursors": {"after": "two"}});
        page
    };
    // Instagram lists all of them, and then doesn't say which account is the club's.
    world.poll(vec![newer(), list(vec![conversation("c1", "12:01:50")])]).await;
    assert_eq!(world.threads().len(), 1);
    // The next run finds only known ones on the first page.
    let news = list(vec![dm("m2", "12:01:50", "maya", "Me again")]);
    world.poll(vec![newer(), account(), news]).await;
    let post = world.posts().into_iter().find(|(_, text)| text.contains("Me again"));
    assert_eq!(post.unwrap().0, thread);
}

#[tokio::test]
async fn a_deleted_thread_gets_a_new_one_only_when_there_is_room() {
    let world = world().await;
    let mut answers = vec![list((1..=20).rev().map(|n| first_dm(n).0).collect()), account()];
    answers.extend((1..=20).map(|n| first_dm(n).1));
    world.poll(answers).await;
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::NotFound));
    let news = || list(vec![dm("m91", "12:03:20", "p1", "Me again")]);
    world.poll(vec![list(vec![conversation("c1", "12:03:20")]), account(), news()]).await;
    assert_eq!((world.threads().len(), world.shown("Me again")), (20, 0));
    world.an_hour_later().await;
    world.poll(vec![list(vec![]), account(), news()]).await;
    assert_eq!((world.threads().len(), world.shown("Me again")), (21, 1));
}

#[tokio::test]
async fn what_waits_is_still_there_after_a_restart() {
    let mut world = world().await;
    let mut answers = vec![list((1..=21).rev().map(|n| first_dm(n).0).collect()), account()];
    answers.extend((1..=20).map(|n| first_dm(n).1));
    world.poll(answers).await;
    assert_eq!((world.threads().len(), world.shown("Hello 21.")), (20, 0));
    let services = world.test.app.services.clone();
    let registry = Registry::new(&connectors::features()).unwrap();
    world.test.app = Arc::new(App::new(services, registry));
    world.runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    world.poll(vec![list(vec![])]).await;
    assert_eq!(
        (world.threads().len(), world.shown("waits for a thread")),
        (20, 1),
        "nor the limit"
    );
    world.an_hour_later().await;
    world.poll(vec![list(vec![]), account(), first_dm(21).1]).await;
    assert_eq!((world.threads().len(), world.shown("Hello 21.")), (21, 1));
}
