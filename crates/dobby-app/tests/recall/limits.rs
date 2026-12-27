//! How often the model is asked for summaries, and what happens to what has to wait.

use super::*;
use dobby_core::visibility::VisibleChannels;
use std::sync::Mutex;

/// What this thread logs, until it is dropped.
struct Log(Arc<Mutex<Vec<u8>>>, #[expect(dead_code)] tracing::subscriber::DefaultGuard);

struct Lines(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn start() -> Self {
        let written = Arc::new(Mutex::new(vec![]));
        let lines = Arc::clone(&written);
        let subscriber = tracing_subscriber::fmt().with_ansi(false);
        let subscriber = subscriber.with_writer(move || Lines(Arc::clone(&lines))).finish();
        Self(written, tracing::subscriber::set_default(subscriber))
    }

    fn count(&self, words: &str) -> usize {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap().matches(words).count()
    }
}

/// Whether this message is in no summary yet.
async fn is_waiting(test: &TestApp, channel: ChannelId, id: u64) -> bool {
    let messages = test.app.services.store.messages();
    let waiting = messages.unsummarized(channel, test.clock.now(), 1000).await.unwrap();
    waiting.iter().any(|message| message.at.message.get() == id)
}

/// Which requests, by their number, had this text in them.
fn asked_about(test: &TestApp, words: &str) -> Vec<usize> {
    texts(test)
        .iter()
        .enumerate()
        .filter(|(_, text)| text.contains(words))
        .map(|(n, _)| n)
        .collect()
}

fn texts(test: &TestApp) -> Vec<String> {
    let text = |request: &ModelRequest| {
        let ModelMessage::User(text) = &request.messages[1] else { panic!() };
        text.as_str().to_owned()
    };
    test.model.edit(|state| state.requests.iter().map(text).collect())
}

/// Needs so long for each answer that a run has time for only one.
struct Slow(Arc<FakeModel>);

#[async_trait]
impl Model for Slow {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(130)).await;
        tokio::time::resume();
        self.0.complete(request).await
    }
}

async fn delete(test: &TestApp, channel: ChannelId, id: u64) {
    let messages = vec![MessageId::new(id)];
    test.app.receive(DiscordEvent::Deleted { channel, messages }).await;
}

async fn count(test: &TestApp, channel: ChannelId, requests: u32) {
    let zone = test.app.time_zone().await.unwrap();
    let today = zone.to_datetime(test.clock.now()).date();
    for _ in 0..requests {
        test.app.services.store.summary_requests().count(today, channel, false).await.unwrap();
    }
}

#[tokio::test]
async fn a_message_that_is_edited_all_day_gets_one_more_summary_a_day() {
    let test = world().await;
    let text = "The plan is ready to go";
    post(&test, GENERAL, 1, text).await;
    for _ in 0..3 {
        test.model.will_say(summary("Plan", "It is ready.", &[quote(1, text)], None));
    }
    summarize(&test).await;
    let sent_at = test.clock.now() - HOUR;
    let mut asked = vec![];
    for _ in 0..30 {
        let edited_at = Some(test.clock.now());
        let message = PostedMessage { sent_at, edited_at, ..TestApp::posted(1, text) };
        test.app.receive(DiscordEvent::Edited(message)).await;
        summarize(&test).await;
        asked.push(requests(&test));
    }
    assert_eq!(asked[..24], [2; 24], "the first edit counts soon, the others together");
    assert_eq!(asked[25..], [3; 5]);
}

#[tokio::test]
async fn a_conversation_that_changed_again_is_hidden_until_the_next_day() {
    let test = world().await;
    let text = "The plan is ready to go";
    let texts = [text, "I will print the posters", "And I will hang them up"];
    for (id, text) in (1..).zip(texts) {
        post(&test, GENERAL, id, text).await;
    }
    for _ in 0..3 {
        test.model.will_say(summary("Plan", "It is ready.", &[quote(1, text)], None));
    }
    summarize(&test).await;
    let shown = async || command(&test, "catchup", vec![]).await;
    delete(&test, GENERAL, 3).await;
    summarize(&test).await;
    assert_eq!(requests(&test), 2);
    assert!(shown().await.contains("It is ready."), "the first time soon");
    delete(&test, GENERAL, 2).await;
    for _ in 0..12 {
        summarize(&test).await;
    }
    assert_eq!(requests(&test), 2);
    let behind = shown().await;
    assert!(
        !behind.contains("It is ready.") && behind.contains("Summaries are behind"),
        "{behind}"
    );
    test.clock.advance(HOUR * 12);
    summarize(&test).await;
    assert_eq!(requests(&test), 3);
}

#[tokio::test]
async fn a_day_has_room_for_so_many_summaries_and_no_channel_takes_them_all() {
    let test = world().await;
    let others = ChannelId::new(12);
    test.discord.edit(|state| {
        state.channels.push(ChannelInfo { id: others, name: "channel".into(), category: None });
    });
    memory::turn_on(&test.app, GUILD, others, TestApp::OFFICER).await.unwrap();
    see(&test, TestApp::OFFICER, others, true);
    // Two channels with more than a day's work, and later one with little.
    let each = 160;
    for id in 0..each {
        post(&test, GENERAL, 2 * id + 1, BUDGET).await;
        post(&test, BOARD, 2 * id + 2, BUDGET).await;
        test.clock.advance(HOUR);
    }
    post(&test, others, 1000, BUDGET).await;
    for _ in 0..=2 * each {
        test.model.will_say(budget());
    }
    test.clock.set("2027-01-02T20:00:00Z".parse().unwrap());
    let store = &test.app.services.store;
    let zone = test.app.time_zone().await.unwrap();
    let used = async || {
        let today = zone.to_datetime(test.clock.now()).date();
        let used = store.summary_requests().on(today).await.unwrap();
        [GENERAL, BOARD, others].map(|channel| used.get(&channel).map_or(0, |count| count.all))
    };
    summarize(&test).await;
    // In turns the oldest and the newest: 1 to 20, then 1000 and 320 to 302.
    assert_eq!(used().await, [19, 20, 1], "a backlog doesn't hold up the news");
    assert!(is_waiting(&test, GENERAL, 21).await && !is_waiting(&test, GENERAL, 19).await);
    let log = Log::start();
    for _ in 0..10 {
        a_minute_later(&test).await;
    }
    assert_eq!(used().await, [147, 147, 1]);
    assert_eq!(requests(&test), 295);
    summarize(&test).await;
    assert_eq!(requests(&test), 295, "also not an hour later");
    assert_eq!(log.count("a daily limit for summaries is reached"), 1);
    let month = ("period", CommandOptionValue::Integer(30));
    let behind = command(&test, "catchup", vec![month]).await;
    assert!(behind.contains("Summaries are behind"), "{behind}");

    test.clock.advance(HOUR * 24);
    summarize(&test).await;
    assert_eq!(requests(&test), 321, "the rest the next day");
}

#[tokio::test]
async fn rebuilds_leave_room_for_new_conversations() {
    let test = world().await;
    let each = 60;
    for id in 0..each {
        for (channel, first) in [(GENERAL, 4 * id + 1), (BOARD, 4 * id + 3)] {
            post(&test, channel, first, BUDGET).await;
            post(&test, channel, first + 1, "I agree with that").await;
        }
        test.clock.advance(HOUR);
    }
    for _ in 0..4 * each {
        test.model.will_say(budget());
    }
    summarize(&test).await;
    for _ in 0..4 {
        a_minute_later(&test).await;
    }
    assert_eq!(requests(&test), 120);
    test.clock.advance(HOUR * 24);
    for id in 0..each {
        delete(&test, GENERAL, 4 * id + 2).await;
        delete(&test, BOARD, 4 * id + 4).await;
    }
    post(&test, BOARD, 1000, BUDGET).await;
    summarize(&test).await;
    assert!(!is_waiting(&test, BOARD, 1000).await);
    for _ in 0..4 {
        a_minute_later(&test).await;
    }
    assert_eq!(requests(&test), 120 + 97 + 1);
    post(&test, BOARD, 1001, BUDGET).await;
    summarize(&test).await;
    assert_eq!(requests(&test), 120 + 97 + 2, "only what is new");
    test.clock.advance(HOUR * 24);
    summarize(&test).await;
    assert_eq!(requests(&test), 240 + 2);
}

#[tokio::test]
async fn a_change_shortly_before_90_days_takes_only_what_rests_on_it() {
    let text = "We settled on Friday for the mixer";
    for is_used_up in [false, true] {
        let test = world().await;
        post(&test, GENERAL, 1, text).await;
        post(&test, GENERAL, 2, "Fine with me, I can come").await;
        post(&test, GENERAL, 3, "And I will bring some snacks").await;
        let proof = [quote(1, text)];
        test.model.will_say(summary("Mixer", "It is on Friday.", &proof, Some("Friday")));
        let sent = test.clock.now();
        summarize(&test).await;
        // From here on the model says nothing useful any more.
        test.clock.advance(HOUR * 24 * 88);
        if is_used_up {
            count(&test, BOARD, 300).await;
        }
        for id in [2, 3] {
            delete(&test, GENERAL, id).await;
            summarize(&test).await;
        }
        test.clock.advance(HOUR * 24 * 3);
        summarize(&test).await;
        assert_eq!(requests(&test), 1, "nothing is built again");
        let access =
            ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
        let visible = VisibleChannels::from_access([(GENERAL, access)]);
        let time = sent - HOUR..sent + HOUR;
        let decisions = &test.app.services.store.decisions();
        let kept = decisions.made(&visible, time, 9).await.unwrap();
        assert_eq!(kept.len(), 1, "used up: {is_used_up}");
        assert_eq!(kept[0].value.expose(), "Friday");
    }
}

#[tokio::test]
async fn one_that_met_a_sleeping_model_does_not_wait_behind_a_backlog() {
    let test = world().await;
    post(&test, GENERAL, 100, "The posters are still at the printer").await;
    // The model gives no answer.
    summarize(&test).await;
    assert_eq!(requests(&test), 1);
    for id in 101..=160 {
        post(&test, BOARD, id, BUDGET).await;
        test.clock.advance(HOUR);
        test.model.will_say(budget());
    }
    summarize(&test).await;
    assert_eq!(asked_about(&test, "The posters"), [0, 4], "every fifth is one that failed");
    assert!(!is_waiting(&test, GENERAL, 100).await);
}

#[tokio::test]
async fn a_request_without_an_answer_counts_too() {
    let test = world().await;
    post(&test, GENERAL, 1, BUDGET).await;
    // An answer that can't be used is asked for twice, and the second request gets none.
    test.model.will_say("no JSON");
    summarize(&test).await;
    assert_eq!(requests(&test), 2);
    let zone = test.app.time_zone().await.unwrap();
    let today = zone.to_datetime(test.clock.now()).date();
    let used = test.app.services.store.summary_requests().on(today).await.unwrap();
    assert_eq!(used[&GENERAL].all, 2);
}

#[tokio::test]
async fn the_log_counts_what_no_summary_had_read_after_90_days() {
    let test = world().await;
    post(&test, GENERAL, 1, BUDGET).await;
    test.model.will_say(budget());
    summarize(&test).await;
    post(&test, GENERAL, 2, BUDGET).await;
    post(&test, GENERAL, 3, BUDGET).await;
    let log = Log::start();
    test.clock.advance(HOUR * 24 * 91);
    // The model runs only after it, as in a backlog.
    let everyday = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    while everyday.tick(&test.app).await.unwrap() {}
    assert_eq!(log.count("messages reached 90 days before a summary could read them unread=2"), 1);
}

#[tokio::test]
async fn a_slow_model_also_gets_the_newest_and_the_failed_ones_in_turn() {
    let mut test = world().await;
    let model = Arc::new(Slow(Arc::clone(&test.model)));
    let services = Services { model, ..test.app.services.clone() };
    test.app = Arc::new(App::new(services, Registry::new(&memory::features()).unwrap()));
    post(&test, GENERAL, 100, "The posters are still at the printer").await;
    // The model gives no answer.
    summarize(&test).await;
    for id in 101..=110 {
        post(&test, BOARD, id, &format!("The budget for item {id} is tight")).await;
        test.clock.advance(HOUR);
        test.model.will_say(json!({"topics": []}).to_string());
    }
    summarize(&test).await;
    for _ in 0..5 {
        a_minute_later(&test).await;
    }
    let turns = ["The posters", "item 110", "item 101", "item 109"];
    assert_eq!(turns.map(|words| asked_about(&test, words)[0]), [0, 1, 2, 3]);
    assert_eq!(asked_about(&test, "The posters"), [0, 4]);
}

#[tokio::test]
async fn a_long_backlog_of_one_channel_cuts_no_conversation_in_two() {
    let test = world().await;
    // More messages than are read at once.
    let (all, each) = (40, 14);
    for conversation in 0..all {
        for message in 1..=each {
            post(&test, GENERAL, conversation * each + message, BUDGET).await;
        }
        test.clock.advance(HOUR);
        test.model.will_say(budget());
    }
    summarize(&test).await;
    assert!(requests(&test) < 40, "those in the middle wait");
    for _ in 0..2 {
        a_minute_later(&test).await;
    }
    assert_eq!(requests(&test), 40);
    // The first line says that these are sources.
    assert!(texts(&test).iter().all(|text| text.lines().count() == 1 + 14));
}
