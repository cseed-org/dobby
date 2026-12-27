//! The notes: what is read for them, what they may say, and what happens when something goes wrong.

use super::{HERE, start, stop, world};
use dobby_app::jobs::{JobRunner, Runner};
use dobby_core::{
    ErrorKind,
    clock::Clock,
    ids::{MessageId, UserId},
    ports::discord::{MessageRef, PostedMessage},
};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::time::Duration;

pub fn say(test: &TestApp, id: u64, name: &str, text: &str) {
    // After Dobby's announcement, whose IDs begin at a million.
    let at = MessageRef { channel: HERE.id, message: MessageId::new(1_000_000 + id) };
    let (author, sent_at) = (UserId::new(100 + id), test.clock.now());
    let author_name = name.into();
    let said = PostedMessage { at, author, author_name, sent_at, ..TestApp::posted(1, text) };
    test.discord.edit(|state| state.posted.push(said));
}

/// A meeting in which this was said, after a message from before it.
pub async fn held(test: &TestApp, about: Option<&str>, said: &[(&str, &str)]) {
    let before = TestApp::posted(5, "an earlier secret");
    test.discord.edit(|state| state.posted.push(before));
    start(test, about).await;
    test.clock.advance(SignedDuration::from_mins(5));
    for (id, (name, text)) in (1..).zip(said) {
        say(test, id, name, text);
    }
}

/// Lets it end by itself.
pub async fn end(test: &TestApp) {
    test.clock.advance(SignedDuration::from_hours(3));
    super::work(test).await;
}

/// What the model runner has to do now.
async fn write(test: &TestApp) {
    let model = JobRunner::new(Runner::Model, Duration::ZERO).unwrap();
    while model.tick(&test.app).await.unwrap() {}
}

async fn later(test: &TestApp, minutes: i64) {
    test.clock.advance(SignedDuration::from_mins(minutes));
    super::work(test).await;
    write(test).await;
}

pub fn item(
    kind: &str,
    status: &str,
    text: &str,
    about: Option<&str>,
    source: usize,
    quote: &str,
) -> Value {
    let about = Vec::from_iter(about);
    json!({"kind": kind, "status": status, "text": text, "about": about, "owner": null, "due": null,
           "sources": [{"source": source, "quote": quote}]})
}

pub fn found(test: &TestApp, items: &[Value]) {
    test.model.will_say(json!({"items": items}).to_string());
}

pub fn written(test: &TestApp, summary: &str, lines: &[(usize, &str)]) {
    let lines: Vec<_> =
        lines.iter().map(|(source, text)| json!({"source": source, "text": text})).collect();
    let summary = json!({"text": summary, "sources": [1]});
    test.model.will_say(json!({"summary": summary, "lines": lines}).to_string());
}

/// The last message in the channel.
pub fn last(test: &TestApp) -> String {
    test.discord.edit(|state| state.sent.last().unwrap().message.text())
}

/// The line with the times of a meeting that just ended by itself.
fn when(test: &TestApp) -> String {
    let ended_at = test.clock.now() - SignedDuration::from_mins(5);
    let started_at = ended_at - SignedDuration::from_hours(3);
    format!("\n-# <t:{}:f> to <t:{}:t>", started_at.as_second(), ended_at.as_second())
}

/// What the model got, one text for each request.
pub fn requests(test: &TestApp) -> Vec<String> {
    use dobby_core::ports::model::ModelMessage;
    test.model.edit(|state| {
        let user = |message: &ModelMessage| match message {
            ModelMessage::User(text) => Some(text.as_str().to_owned()),
            _ => None,
        };
        state.requests.iter().map(|it| it.messages.iter().filter_map(user).collect()).collect()
    })
}

pub const LAWN: &str = "we agreed: the mixer is on the lawn";
const FAIR: &str = "maybe the career fair could start at 6";
pub const ROOM: &str = "I will book the room by Friday";

pub async fn is_waiting(test: &TestApp) -> bool {
    !test.app.services.store.meetings().without_notes().await.unwrap().is_empty()
}

#[tokio::test]
async fn two_events_are_kept_apart_and_what_is_only_proposed_is_marked() {
    let test = world().await;
    test.dashboard.edit(|state| {
        state.events.truncate(1);
        state.events.push(dobby_testkit::fakes::FakeDashboard::event("fair", "Career fair 2027"));
    });
    held(&test, None, &[("Sam", LAWN), ("Robin", FAIR), ("Robin", ROOM)]).await;
    end(&test).await;
    assert!(last(&test).contains("The notes follow here"));
    let mut task =
        item("task", "decided", "Book the room", None, 3, "I will book the room by Friday");
    (task["owner"], task["due"]) = (json!("Robin"), json!("friday"));
    found(
        &test,
        &[
            item("decision", "decided", "The mixer is on the lawn", Some("the mixer"), 1, LAWN),
            item("decision", "proposed", "Start at 6", Some("career fair"), 2, "could start at 6"),
            task,
        ],
    );
    let lines = [(1, "On the lawn"), (2, "Start at 6"), (3, "Book the room")];
    written(&test, "The mixer is on the lawn.", &lines);
    write(&test).await;
    assert_eq!(
        last(&test),
        format!(
            "**Notes of this meeting**{}, with Sam, Robin\nThe mixer is on the lawn.\n\n__the mixer__\n\
             **Decisions**\n- The mixer is on the lawn\n\n__career fair__\n**Decisions**\n- Proposed: Start at 6\n\n\
             __Other__\n**Tasks**\n- Book the room (Robin, friday)",
            when(&test)
        )
    );
    assert!(!is_waiting(&test).await);
    let first = &requests(&test)[0];
    assert!(first.contains("Robin, Sat 2026-12-26 04:05"), "{first}");
    assert!(!first.contains("secret") && !first.contains("noting"), "{first}");
    assert!(!requests(&test).concat().contains("2027"), "the club's events are not sent");

    test.close_channel();
    let sent = test.messages_sent();
    later(&test, 120).await;
    assert_eq!(test.messages_sent(), sent, "once");
}

#[tokio::test]
async fn what_holds_for_two_events_is_said_once_with_both() {
    let test = world().await;
    let said = "one banner is enough for the mixer and the career fair";
    held(&test, None, &[("Sam", said)]).await;
    end(&test).await;
    let mut both = item("decision", "decided", "One banner is enough for both", None, 1, said);
    both["about"] = json!(["the mixer", "career fair", "the gala"]);
    found(&test, &[both]);
    written(&test, "", &[(1, "One banner for both")]);
    write(&test).await;
    let text = last(&test);
    assert!(
        text.ends_with(
            "\n\n__the mixer, career fair__\n**Decisions**\n- the mixer and career fair: \
             One banner is enough for both"
        ),
        "{text}"
    );
}

#[tokio::test]
async fn only_officers_read_a_full_name_that_nobody_said() {
    let test = world().await;
    test.dashboard.edit(|state| state.events.truncate(1));
    test.close_channel();
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    found(&test, &[item("decision", "decided", "It is on the lawn", Some("the mixer"), 1, LAWN)]);
    written(&test, "", &[(1, "On the lawn")]);
    write(&test).await;
    assert!(
        last(&test).contains("__Spring mixer__\n**Decisions**\n- the mixer: It is on the lawn"),
        "{}",
        last(&test)
    );
}

#[tokio::test]
async fn the_name_of_a_draft_event_that_nobody_said_is_not_in_the_notes() {
    let test = world().await;
    test.dashboard.edit(|state| {
        state.events[0].status = dobby_core::ports::dashboard::EventStatus::Draft;
    });
    held(&test, Some("Spring mixer"), &[("Sam", ROOM)]).await;
    end(&test).await;
    found(&test, &[item("task", "decided", "Book the room", None, 1, ROOM)]);
    written(&test, "", &[(1, "Book the room")]);
    write(&test).await;
    let text = last(&test);
    assert!(
        text.starts_with("**Notes of this meeting**") && text.contains("Book the room"),
        "{text}"
    );
    let all = test
        .discord
        .edit(|state| state.sent.iter().map(|sent| sent.message.text()).collect::<String>());
    assert!(!all.contains("Spring mixer"), "{all}");
}

#[tokio::test]
async fn what_is_not_proven_is_left_out() {
    let test = world().await;
    held(&test, Some("Spring mixer"), &[("Sam", LAWN), ("Robin", ROOM), ("Eve", "it costs 200")])
        .await;
    end(&test).await;
    let mut task =
        item("task", "decided", "Book the room", Some("gala"), 2, "book the room by Friday");
    (task["owner"], task["due"]) = (json!("Ada"), json!("Monday"));
    found(
        &test,
        &[
            item(
                "decision",
                "decided",
                "Raj pays for everything",
                None,
                1,
                "Raj pays for everything",
            ),
            item("change", "decided", "It costs 300", None, 3, "it costs 200"),
            item("change", "decided", "Unknown source", None, 9, LAWN),
            task,
        ],
    );
    written(&test, "The room gets booked.", &[(1, "Book the room")]);
    write(&test).await;
    // No "gala" was named, nor Ada, nor Monday.
    assert_eq!(
        last(&test),
        format!(
            "**Notes of this meeting: Spring mixer**{}, with Sam, Robin, Eve\nThe room gets booked.\n\n\
             __Spring mixer__\n**Tasks**\n- Book the room",
            when(&test)
        )
    );
}

#[tokio::test]
async fn what_was_found_is_shown_even_if_the_model_then_writes_nothing() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN), ("Robin", ROOM)]).await;
    end(&test).await;
    found(
        &test,
        &[
            item("decision", "proposed", "The mixer is on the lawn", None, 1, LAWN),
            item("task", "decided", "Book the room", None, 2, ROOM),
        ],
    );
    test.model.will_say(json!({"summary": {"text": "", "sources": []}, "lines": []}).to_string());
    write(&test).await;
    let text = last(&test);
    assert!(text.contains("- Proposed: The mixer is on the lawn"), "{text}");
    assert!(text.ends_with("- Book the room") && !text.contains("nothing was decided"), "{text}");
    // The model hears what is open.
    let asked = requests(&test).remove(1);
    assert!(asked.contains("only proposed decision") && asked.contains("decided task"), "{asked}");
}

#[tokio::test]
async fn nobody_gets_a_task_that_only_the_model_gave_them() {
    let test = world().await;
    let said = [
        ("Sam", "someone should book the room"),
        ("Raj", "hi all"),
        ("Maya", "I'll order the pizza"),
    ];
    held(&test, None, &said).await;
    end(&test).await;
    let items = [
        item("task", "decided", "Raj books the room", None, 1, said[0].1),
        item("task", "decided", "Someone books the room", None, 1, said[0].1),
        item("task", "decided", "Maya orders the pizza", None, 3, said[2].1),
    ];
    found(&test, &items);
    written(&test, "", &[(1, "Someone books the room"), (2, "Maya orders the pizza")]);
    write(&test).await;
    let text = last(&test);
    assert!(text.ends_with("- Someone books the room\n- Maya orders the pizza"), "{text}");
}

#[tokio::test]
async fn a_channel_that_becomes_the_one_for_instagram_messages_gets_no_notes() {
    for is_read_before in [false, true] {
        let test = world().await;
        held(&test, None, &[("Sam", LAWN)]).await;
        end(&test).await;
        if is_read_before {
            found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
            // The model is away for the second step.
            write(&test).await;
        }
        let (asked, sent) = (requests(&test).len(), test.messages_sent());
        test.app.set_dm_relay(Some(HERE.id), TestApp::OFFICER).await.unwrap();
        later(&test, 5).await;
        assert_eq!((requests(&test).len(), test.messages_sent()), (asked, sent));
        assert!(!is_waiting(&test).await);
    }
}

#[tokio::test]
async fn notes_that_are_too_long_are_asked_for_once_more_and_then_cut() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    let long = "This is a long sentence that says a lot about the lawn and the mixer there";
    // The same text twice is one line, so make them differ.
    let texts: Vec<String> = (0..12).map(|at| format!("{long}{}", "!".repeat(at))).collect();
    let items: Vec<_> =
        texts.iter().map(|text| item("decision", "decided", text, None, 1, LAWN)).collect();
    found(&test, &items);
    let lines: Vec<_> = (1..).zip(texts.iter().map(String::as_str)).collect();
    written(&test, "Much was said.", &lines);
    written(&test, "Much was said.", &lines);
    write(&test).await;
    let text = last(&test);
    assert_eq!(requests(&test).len(), 3);
    assert!(text.contains("left out to stay short."), "{text}");
    let words = text.split_whitespace().filter(|word| word.contains(char::is_alphanumeric)).count();
    // The title, the times, the people and the name of the section come on top.
    assert!(words <= 120 + 12, "{words}");
}

#[tokio::test]
async fn a_meeting_without_results_says_so_and_an_empty_one_asks_no_model() {
    let test = world().await;
    held(&test, None, &[("Sam", "hello everyone, nice weather")]).await;
    end(&test).await;
    found(&test, &[]);
    write(&test).await;
    assert!(last(&test).contains("nothing was decided"), "{}", last(&test));
    assert_eq!(requests(&test).len(), 1);

    start(&test, None).await;
    stop(&test).await;
    write(&test).await;
    assert!(last(&test).contains("nothing was decided"), "{}", last(&test));
    assert_eq!(requests(&test).len(), 1);
}

#[tokio::test]
async fn what_is_deleted_or_edited_before_the_notes_are_shown_is_not_in_them() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN), ("Robin", ROOM)]).await;
    end(&test).await;
    test.discord.edit(|state| state.posted.retain(|it| it.content.expose() != ROOM));
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    // The model is away for the second step, and Sam changes the message meanwhile.
    write(&test).await;
    assert!(!requests(&test).concat().contains("book the room"));
    assert!(is_waiting(&test).await);
    test.discord.edit(|state| {
        let said = state.posted.last_mut().unwrap();
        said.content = "we agreed: the mixer is in the gym".into();
        said.edited_at = Some("2026-12-26T16:00:00Z".parse().unwrap());
    });
    found(
        &test,
        &[item("decision", "decided", "It is in the gym", None, 1, "the mixer is in the gym")],
    );
    written(&test, "", &[(1, "In the gym")]);
    later(&test, 5).await;
    assert!(last(&test).ends_with("- In the gym"), "{}", last(&test));
}

#[tokio::test]
async fn a_model_that_is_away_is_asked_again_and_only_for_what_is_missing() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    write(&test).await;
    assert!(is_waiting(&test).await);
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    later(&test, 5).await;
    assert_eq!(requests(&test).len(), 3, "the second step failed");
    written(&test, "", &[(1, "On the lawn")]);
    // Discord is away as well when they are to be shown.
    test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    later(&test, 5).await;
    assert!(is_waiting(&test).await);
    later(&test, 5).await;
    assert_eq!(requests(&test).len(), 4);
    assert!(last(&test).ends_with("- On the lawn"), "{}", last(&test));
}

#[tokio::test]
async fn after_a_day_dobby_gives_up_and_says_so() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    for _ in 0..23 {
        later(&test, 60).await;
    }
    assert!(is_waiting(&test).await);
    later(&test, 61).await;
    assert!(!is_waiting(&test).await);
    assert!(last(&test).starts_with("Dobby couldn't write the notes"), "{}", last(&test));
    let asked = requests(&test).len();
    later(&test, 60).await;
    assert_eq!(requests(&test).len(), asked);
}

#[tokio::test]
async fn answers_that_nobody_can_use_end_it_after_three_tries() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    for _ in 0..6 {
        test.model.will_say("not JSON");
    }
    write(&test).await;
    later(&test, 5).await;
    assert!(is_waiting(&test).await);
    later(&test, 5).await;
    assert!(!is_waiting(&test).await);
    assert!(last(&test).starts_with("Dobby couldn't write the notes"), "{}", last(&test));

    // If only the wording can't be used, what was found stands for itself.
    held(&test, None, &[]).await;
    say(&test, 50, "Sam", LAWN);
    end(&test).await;
    found(&test, &[item("decision", "decided", "The mixer is on the lawn", None, 1, LAWN)]);
    test.model.will_say("not JSON");
    test.model.will_say("{}");
    write(&test).await;
    assert!(last(&test).ends_with("**Decisions**\n- The mixer is on the lawn"), "{}", last(&test));
}

#[tokio::test]
async fn a_day_has_a_limit_and_a_restart_does_not_lift_it() {
    let test = world().await;
    let meetings = test.app.services.store.meetings();
    while meetings.count_request("2026-12-26".parse().unwrap(), 100).await.unwrap() {}
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    found(&test, &[]);
    write(&test).await;
    assert!(requests(&test).is_empty() && is_waiting(&test).await);
    // Midnight in the club's time zone is 17 hours after the end.
    for _ in 0..18 {
        later(&test, 60).await;
    }
    assert_eq!(requests(&test).len(), 1);
    assert!(!is_waiting(&test).await);
}

#[tokio::test]
async fn as_much_as_three_hours_of_speech_is_read_whole_and_each_request_counts() {
    let test = world().await;
    let text = "word ".repeat(300);
    held(&test, None, &vec![("Sam", &*text); 100]).await;
    end(&test).await;
    // Ten messages fit in one request.
    for _ in 0..10 {
        found(&test, &[]);
    }
    write(&test).await;
    assert_eq!(requests(&test).len(), 10);
    assert!(!is_waiting(&test).await && !last(&test).contains("too long for Dobby"));
    let meetings = test.app.services.store.meetings();
    let day = "2026-12-26".parse().unwrap();
    assert!(meetings.count_request(day, 11).await.unwrap(), "ten were counted");
    assert!(!meetings.count_request(day, 11).await.unwrap());
}

#[tokio::test]
async fn one_that_was_stopped_ends_at_dobbys_message() {
    let test = world().await;
    held(&test, None, &[]).await;
    stop(&test).await;
    say(&test, 9, "Eve", "this came after the end");
    write(&test).await;
    assert!(requests(&test).is_empty());
    assert!(last(&test).contains("nothing was decided"));
}

#[tokio::test]
async fn nothing_that_people_wrote_is_stored() {
    let test = world().await;
    held(&test, None, &[("Sam", "we agreed: the zanzibar plan is on")]).await;
    let is_stored = async || {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("copy.sqlite3");
        test.app.services.store.backup(&file).await.unwrap();
        let live = test.app.services.store.messages();
        let kept = live.known(HERE.id, MessageId::new(0), 10).await.unwrap();
        let bytes = std::fs::read(&file).unwrap();
        !kept.is_empty() || bytes.windows(8).any(|part| part == b"zanzibar")
    };
    end(&test).await;
    let quote = "the zanzibar plan is on";
    found(&test, &[item("decision", "decided", "The zanzibar plan is on", None, 1, quote)]);
    write(&test).await;
    assert!(is_waiting(&test).await && !is_stored().await, "while it waits");
    written(&test, "", &[(1, "The zanzibar plan is on")]);
    later(&test, 5).await;
    assert!(last(&test).contains("zanzibar") && !is_stored().await);
}
