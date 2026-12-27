//! The notes: what is read for them, what they may say, and what happens when something goes wrong.

use super::{HERE, THREAD, meeting, start, stop, world};
use dobby_app::{
    App, Registry,
    app::ACCESS_POLICY,
    jobs::{JobRunner, Runner},
    meetings,
};
use dobby_core::{
    ErrorKind,
    access::AccessPolicy,
    clock::Clock,
    ids::{MessageId, RoleId, UserId},
    ports::{
        dashboard::{Certainty, MeetingResult, NoteItemKind, NoteStatus, Recording},
        discord::{ChannelPlace, Destination, DiscordEvent, MessageRef, PostedMessage},
    },
};
use dobby_store::meetings::UnsentNotes;
use dobby_testkit::{
    TestApp,
    fakes::{DashboardState, FakeDashboard, NoteHere},
};
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

pub fn say(test: &TestApp, id: u64, name: &str, text: &str) {
    // After Dobby's announcement, whose IDs begin at a million.
    let at = MessageRef { channel: HERE.id, message: MessageId::new(1_000_000 + id) };
    let (author, sent_at) = (UserId::new(100 + id), test.clock.now());
    let author_name = name.into();
    let said = PostedMessage { at, author, author_name, sent_at, ..TestApp::posted(1, text) };
    test.discord.edit(|state| state.posted.push(said));
}

/// A meeting in which this was said, after a message from before it.
async fn held(test: &TestApp, about: Option<&str>, said: &[(&str, &str)]) {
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
pub async fn write(test: &TestApp) {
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

/// All that Dobby sent to people in DMs.
fn dms(test: &TestApp) -> Vec<String> {
    test.discord.edit(|state| {
        let dms = state.sent.iter().filter(|sent| sent.to == Destination::Person(TestApp::OFFICER));
        dms.map(|sent| sent.message.text()).collect()
    })
}

/// How many messages are in the channel.
fn in_channel(test: &TestApp) -> usize {
    test.discord.edit(|state| {
        state.sent.iter().filter(|sent| sent.to == Destination::Channel(HERE.id)).count()
    })
}

/// The last meeting on the dashboard.
pub fn draft(test: &TestApp) -> NoteHere {
    test.dashboard.edit(|state| state.meeting_notes.last().unwrap().clone())
}

fn change(test: &TestApp, change: impl FnOnce(&mut NoteHere)) {
    test.dashboard.edit(|state| change(state.meeting_notes.last_mut().unwrap()));
}

pub fn result(test: &TestApp) -> MeetingResult {
    draft(test).result.expect("there are notes")
}

/// The notes on the dashboard, a line for each part.
pub fn filed(test: &TestApp) -> Vec<String> {
    let MeetingResult { summary, items, gaps, .. } = result(test);
    let lines = items.into_iter().map(|item| {
        let links = [item.event_ids, item.project_ids].concat().join("+");
        let kind = match item.kind {
            NoteItemKind::Decision => "decision",
            NoteItemKind::Update => "update",
            NoteItemKind::Task => "task",
        };
        let certainty = match item.certainty {
            Certainty::Decided => "",
            Certainty::Proposed => "proposed ",
            Certainty::Unclear => "unclear ",
        };
        let more: String =
            [item.owner, item.due].into_iter().flatten().map(|it| format!(", {it}")).collect();
        format!("[{links}] {certainty}{kind}: {}{more}", item.text)
    });
    std::iter::once(summary).chain(lines).chain(gaps).collect()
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

const LAWN: &str = "we agreed: the mixer is on the lawn";
const FAIR: &str = "maybe the career fair could start at 6";
const ROOM: &str = "I will book the room by Friday";

async fn is_waiting(test: &TestApp) -> bool {
    !test.app.services.store.meetings().without_notes().await.unwrap().is_empty()
}

#[tokio::test]
async fn two_events_are_kept_apart_and_what_is_only_proposed_is_marked() {
    let test = world().await;
    test.dashboard.edit(|state| {
        state.events.truncate(1);
        state.events.push(FakeDashboard::event("fair", "Career fair 2027"));
    });
    held(&test, None, &[("Sam", LAWN), ("Robin", FAIR), ("Robin", ROOM)]).await;
    let started_at = test.clock.now() - SignedDuration::from_mins(5);
    end(&test).await;
    let mut task =
        item("task", "decided", "Book the room", None, 3, "I will book the room by Friday");
    (task["owner"], task["due"]) = (json!("Robin"), json!("friday"));
    found(
        &test,
        &[
            item("decision", "decided", "The mixer is on the lawn", Some("the mixer"), 1, LAWN),
            item("change", "proposed", "Start at 6", Some("career fair"), 2, "could start at 6"),
            task,
        ],
    );
    let lines = [(1, "The mixer: on the lawn"), (2, "Start at 6"), (3, "Book the room")];
    written(&test, "The mixer is on the lawn.", &lines);
    write(&test).await;
    assert_eq!(
        filed(&test),
        [
            "The mixer is on the lawn.",
            "[mixer] decision: The mixer: on the lawn",
            "[fair] proposed update: career fair: Start at 6",
            "[] task: Book the room, Robin, friday",
        ]
    );
    let NoteHere { officer, note, .. } = draft(&test);
    let draft = note.draft.unwrap();
    assert_eq!((officer, note.recording), (TestApp::OFFICER, Some(Recording::Done)));
    assert_eq!(draft.title.expose(), "Meeting in Discord");
    let ended_at = started_at + SignedDuration::from_hours(3);
    assert_eq!((draft.starts_at, draft.ends_at), (Some(started_at), Some(ended_at)));
    assert!(!is_waiting(&test).await);
    let first = &requests(&test)[0];
    assert!(first.contains("Robin, Sat 2026-12-26 04:05"), "{first}");
    assert!(!first.contains("secret") && !first.contains("noting"), "{first}");
    assert!(!requests(&test).concat().contains("2027"), "the club's events are not sent");

    // The channel heard only that it began and ended.
    assert_eq!(in_channel(&test), 2);
    let [dm] = &dms(&test)[..] else { panic!("one DM: {:?}", dms(&test)) };
    assert!(dm.starts_with("**Your draft is ready.**") && !dm.contains("lawn"), "{dm}");
    assert!(dm.contains(&note.url), "{dm}");
    let sent = test.messages_sent();
    later(&test, 120).await;
    assert_eq!(test.messages_sent(), sent, "once");
}

#[tokio::test]
async fn what_holds_for_two_events_is_said_once_with_both() {
    let test = world().await;
    test.dashboard.edit(|state| {
        state.events.truncate(1);
        state.events.push(FakeDashboard::event("fair", "Career fair"));
    });
    let said = "one banner is enough for the mixer and the career fair";
    held(&test, None, &[("Sam", said)]).await;
    end(&test).await;
    let mut both = item("decision", "decided", "One banner is enough for both", None, 1, said);
    both["about"] = json!(["the mixer", "career fair", "the gala"]);
    found(&test, &[both]);
    written(&test, "", &[(1, "One banner for both")]);
    write(&test).await;
    let text = "the mixer and career fair: One banner is enough for both";
    assert_eq!(filed(&test), [String::new(), format!("[mixer+fair] decision: {text}")]);
}

#[tokio::test]
async fn it_belongs_to_whoever_started_it_and_names_the_officers_who_wrote() {
    let (test, robin) = (world().await, UserId::new(102));
    test.dashboard.edit(|state| {
        let mut gone = FakeDashboard::officer("3", UserId::new(103));
        gone.active = false;
        state.officers.extend([FakeDashboard::officer("2", robin), gone]);
        state.officers.push(FakeDashboard::officer("4", UserId::new(104)));
    });
    // IDs 101 to 103 write: no officer, Robin, and someone who no longer is one.
    held(&test, Some("Robot arm"), &[("Sam", LAWN), ("Robin", ROOM), ("Eve", FAIR)]).await;
    end(&test).await;
    found(&test, &[]);
    write(&test).await;
    assert_eq!(result(&test).attendee_ids, ["2"]);
    let draft = draft(&test).note.draft.unwrap();
    assert_eq!((draft.title.expose(), draft.event), ("Robot arm", None), "it is a project");

    start(&test, Some("Spring mixer")).await;
    stop(&test).await;
    write(&test).await;
    let draft = self::draft(&test).note.draft.unwrap();
    assert_eq!(draft.event.unwrap().id, "mixer");
}

#[tokio::test]
async fn only_a_channel_that_every_officer_can_read_is_not_restricted() {
    let test = world().await;
    let restricted = async |place: ChannelPlace| {
        meeting(&test.app, TestApp::OFFICER, place, "start", None).await;
        meeting(&test.app, TestApp::OFFICER, place, "stop", None).await;
        write(&test).await;
        draft(&test).note.draft.unwrap().restricted
    };
    assert!(restricted(HERE).await, "nobody is known to read it");
    test.close_channel();
    assert!(!restricted(HERE).await);
    test.discord.edit(|state| state.threads.insert(THREAD.id, (HERE.id, None)));
    assert!(!restricted(THREAD).await, "a public thread is like its channel");
    // A private one, though every officer is in it.
    test.discord.edit(|state| {
        let access = state.access[&(TestApp::OFFICER, HERE.id)];
        state.access.insert((TestApp::OFFICER, THREAD.id), access);
    });
    assert!(restricted(THREAD).await);
    test.dashboard.edit(|state| {
        state.officers.push(FakeDashboard::officer("2", UserId::new(102)));
    });
    assert!(restricted(HERE).await, "one officer can't");
    test.dashboard.edit(|state| state.officers[1].discord_id = None);
    assert!(!restricted(HERE).await, "without a linked account they don't count");
    // Someone else with an officer role can't read it, though the dashboard doesn't know them.
    let policy = AccessPolicy {
        officer: [TestApp::OFFICER_ROLE].into(),
        director: [RoleId::new(51)].into(),
        ..AccessPolicy::default()
    };
    let settings = test.app.services.store.settings();
    settings.set(&ACCESS_POLICY, &policy, None, test.clock.now()).await.unwrap();
    assert!(restricted(HERE).await);
}

#[tokio::test]
async fn a_dashboard_in_the_way_is_said_once_and_only_to_the_organizer() {
    let test = world().await;
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::NotBuilt));
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    write(&test).await;
    later(&test, 5).await;
    later(&test, 60).await;
    assert!(is_waiting(&test).await);
    assert!(requests(&test).is_empty(), "nothing is written for it before");
    let [dm] = &dms(&test)[..] else { panic!("one DM: {:?}", dms(&test)) };
    assert!(dm.contains("tries again for a day") && dm.contains("no meeting notes yet"), "{dm}");
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
    written(&test, "", &[(1, "The mixer is on the lawn")]);
    later(&test, 60).await;
    assert_eq!(filed(&test)[1], "[] decision: The mixer is on the lawn");
    assert_eq!((dms(&test).len(), in_channel(&test)), (2, 2));
}

#[tokio::test]
async fn an_answer_that_got_lost_makes_no_second_draft() {
    let test = world().await;
    held(&test, None, &[]).await;
    stop(&test).await;
    let meetings = test.app.services.store.meetings();
    write(&test).await;
    assert_eq!(result(&test).items, []);
    // As if Dobby had stopped right after it asked: the same request again.
    start(&test, None).await;
    stop(&test).await;
    let id = meetings.without_notes().await.unwrap()[0].id;
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::NotBuilt));
    write(&test).await;
    let asked = meetings.without_notes().await.unwrap().remove(0);
    let request = asked.request.expect("it is noted before it is sent");
    assert_eq!((asked.id, asked.draft), (id, None));
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    // Whoever can read the channel now makes no difference.
    test.close_channel();
    later(&test, 5).await;
    assert_eq!(draft(&test).note.draft.unwrap().restricted, request.restricted);
    assert_eq!(test.dashboard.edit(|state| state.meeting_notes.len()), 2);
}

#[tokio::test]
async fn an_officer_who_deleted_or_shared_the_draft_ends_it() {
    for is_deleted in [true, false] {
        let test = world().await;
        held(&test, None, &[("Sam", LAWN)]).await;
        end(&test).await;
        // The model is away, so there is only the draft.
        write(&test).await;
        assert!(is_waiting(&test).await);
        assert_eq!(draft(&test).note.recording, Some(Recording::Processing));
        if is_deleted {
            test.dashboard.edit(|state| state.meeting_notes.clear());
        } else {
            change(&test, |here| (here.note.status, here.note.draft) = (NoteStatus::Shared, None));
        }
        found(&test, &[]);
        later(&test, 5).await;
        assert!(!is_waiting(&test).await && dms(&test).is_empty(), "{:?}", dms(&test));
        let has_notes = |state: &mut DashboardState| {
            state.meeting_notes.iter().any(|here| here.result.is_some())
        };
        assert!(!test.dashboard.edit(has_notes));
    }
}

#[tokio::test]
async fn someone_without_dms_still_gets_the_draft() {
    let test = world().await;
    test.discord.edit(|state| state.closed_dms.insert(TestApp::OFFICER));
    held(&test, None, &[]).await;
    assert!(stop(&test).await.contains("under Meeting Notes"));
    write(&test).await;
    assert_eq!(draft(&test).note.recording, Some(Recording::Done));
    assert!(!is_waiting(&test).await && dms(&test).is_empty());
    assert_eq!(in_channel(&test), 2);
}

#[tokio::test]
async fn the_name_of_a_draft_event_is_only_on_the_dashboard() {
    let test = world().await;
    test.dashboard.edit(|state| {
        state.events[0].status = dobby_core::ports::dashboard::EventStatus::Draft;
    });
    held(&test, Some("Spring mixer"), &[("Sam", ROOM)]).await;
    end(&test).await;
    found(&test, &[item("task", "decided", "Book the room", None, 1, ROOM)]);
    written(&test, "", &[(1, "Book the room")]);
    write(&test).await;
    assert_eq!(filed(&test), ["", "[mixer] task: Spring mixer: Book the room"]);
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
        filed(&test),
        ["The room gets booked.", "[mixer] task: Spring mixer: Book the room"]
    );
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
    assert_eq!(requests(&test).len(), 3);
    let MeetingResult { summary, items, gaps, .. } = result(&test);
    let [gap] = &gaps[..] else { panic!("one gap: {gaps:?}") };
    assert_eq!(
        *gap,
        format!("Left out to keep the notes short, the least certain first: {}.", 12 - items.len())
    );
    let texts = items.iter().map(|item| &item.text).chain([&summary]);
    let words: usize = texts.map(|text| text.split_whitespace().count()).sum();
    assert!(items.len() > 3 && words <= 120, "{words}");
}

#[tokio::test]
async fn a_meeting_without_results_says_so_and_an_empty_one_asks_no_model() {
    let test = world().await;
    held(&test, None, &[("Sam", "hello everyone, nice weather")]).await;
    end(&test).await;
    found(&test, &[]);
    write(&test).await;
    assert!(dms(&test).last().unwrap().contains("found nothing to note"), "{:?}", dms(&test));
    assert_eq!(filed(&test), [""]);
    assert_eq!(requests(&test).len(), 1);

    start(&test, None).await;
    stop(&test).await;
    write(&test).await;
    assert!(dms(&test).last().unwrap().contains("found nothing to note"), "{:?}", dms(&test));
    assert_eq!(filed(&test), [""]);
    assert_eq!(requests(&test).len(), 1);
}

#[tokio::test]
async fn what_is_deleted_or_edited_before_the_notes_are_filed_is_not_in_them() {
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
    assert_eq!(filed(&test), ["", "[] decision: In the gym"]);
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
    // The dashboard is away as well when they are to be filed.
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::NotBuilt));
    later(&test, 5).await;
    assert!(is_waiting(&test).await);
    assert!(dms(&test)[0].contains("tries again for a day"));
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    later(&test, 5).await;
    assert_eq!(requests(&test).len(), 4, "what is written is only sent again");
    assert_eq!(filed(&test), ["", "[] decision: On the lawn"]);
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
    assert!(dms(&test)[0].starts_with("Dobby couldn't make the notes"), "{:?}", dms(&test));
    let NoteHere { note, reason, result, .. } = draft(&test);
    assert_eq!((note.recording, result), (Some(Recording::Failed), None));
    assert_eq!(reason, Some("Dobby couldn't write the notes."));
    assert_eq!(in_channel(&test), 2);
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
    assert!(dms(&test)[0].starts_with("Dobby couldn't make the notes"), "{:?}", dms(&test));

    // If only the wording can't be used, what was found stands for itself.
    held(&test, None, &[]).await;
    say(&test, 50, "Sam", LAWN);
    end(&test).await;
    found(&test, &[item("decision", "decided", "The mixer is on the lawn", None, 1, LAWN)]);
    test.model.will_say("not JSON");
    test.model.will_say("{}");
    write(&test).await;
    assert_eq!(filed(&test), ["", "[] decision: The mixer is on the lawn"]);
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
    assert!(!is_waiting(&test).await && result(&test).gaps.is_empty());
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
    assert_eq!(filed(&test), [""]);
}

/// The same database and services in a program that has just started.
fn restarted(test: &TestApp) -> Arc<App> {
    let features = Registry::new(&meetings::features()).unwrap();
    Arc::new(App::new(test.app.services.clone(), features))
}

async fn later_in(app: &Arc<App>, test: &TestApp, minutes: i64) {
    test.clock.advance(SignedDuration::from_mins(minutes));
    for runner in [Runner::Everyday, Runner::Model] {
        let runner = JobRunner::new(runner, Duration::ZERO).unwrap();
        while runner.tick(app).await.unwrap() {}
    }
}

/// The notes of a meeting are finished, but this keeps the dashboard from taking them.
async fn finished(test: &TestApp, fail: Option<ErrorKind>) {
    held(test, None, &[("Sam", "we agreed: the zanzibar plan is on")]).await;
    end(test).await;
    let quote = "the zanzibar plan is on";
    found(test, &[item("decision", "decided", "The zanzibar plan is on", None, 1, quote)]);
    // The draft is there before the dashboard goes away.
    write(test).await;
    assert!(is_waiting(test).await);
    written(test, "", &[(1, "The zanzibar plan is on")]);
    test.dashboard.edit(|state| state.meeting_notes_fail = fail);
    later(test, 5).await;
}

async fn unsent(test: &TestApp) -> Option<UnsentNotes> {
    let meetings = test.app.services.store.meetings();
    let id = test.dashboard.edit(|state| state.meeting_notes.last().map(|it| it.note.id.clone()));
    meetings.unsent_notes(&id?, test.clock.now()).await.unwrap()
}

#[tokio::test]
async fn finished_notes_outlast_an_hour_without_the_dashboard_and_a_restart() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    let kept = unsent(&test).await.expect("they are kept");
    let asked = requests(&test).len();
    let app = restarted(&test);
    later_in(&app, &test, 30).await;
    assert!(is_waiting(&test).await);
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    later_in(&app, &test, 60).await;
    assert_eq!(filed(&test), ["", "[] decision: The zanzibar plan is on"]);
    assert_eq!(requests(&test).len(), asked, "the model is not asked again");
    let has_key = |key: &str| {
        test.dashboard.edit(|state| state.keys.contains_key(&(TestApp::OFFICER, key.to_owned())))
    };
    assert!(has_key(&kept.key), "with the same key");
    assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
}

/// Its maker left, or it was revoked or expired: a 401 or a 403.
#[tokio::test]
async fn finished_notes_wait_for_a_new_token() {
    for refused in [ErrorKind::NotConfigured, ErrorKind::NotAllowed] {
        let test = world().await;
        finished(&test, Some(refused)).await;
        let kept = unsent(&test).await.expect("they are kept");
        // More often than any failure of the notes themselves may happen.
        for _ in 0..20 {
            later(&test, 60).await;
        }
        assert!(is_waiting(&test).await, "{refused:?}");
        assert_eq!(unsent(&test).await.as_ref(), Some(&kept));
        // Dobby starts again with a new token.
        test.dashboard.edit(|state| state.meeting_notes_fail = None);
        later_in(&restarted(&test), &test, 60).await;
        assert_eq!(result(&test), kept.result);
        let key = (TestApp::OFFICER, kept.key);
        assert!(test.dashboard.edit(|state| state.keys.contains_key(&key)), "with the same key");
        assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
    }
}

#[tokio::test]
async fn an_answer_that_got_lost_files_nothing_twice() {
    let test = world().await;
    test.dashboard.edit(|state| state.lose_next_answer = true);
    finished(&test, None).await;
    assert!(is_waiting(&test).await && draft(&test).result.is_some(), "the dashboard has them");
    let kept = unsent(&test).await.unwrap();
    // The officer goes on with them meanwhile: another result would be refused as edited.
    change(&test, |here| here.note.draft.as_mut().unwrap().text_edited = true);
    let keys = test.dashboard.edit(|state| state.keys.len());
    later(&test, 5).await;
    assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
    assert_eq!(test.dashboard.edit(|state| state.keys.len()), keys, "it was the same request");
    assert_eq!(result(&test), kept.result);
    assert!(dms(&test).last().unwrap().starts_with("**Your draft is ready.**"));
}

#[tokio::test]
async fn what_changes_before_the_dashboard_takes_them_is_written_anew() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    let old = unsent(&test).await.unwrap();
    test.discord.edit(|state| state.posted.retain(|it| !it.content.expose().contains("zanzibar")));
    later(&test, 5).await;
    let new = unsent(&test).await.unwrap();
    assert!(new.key != old.key && new.result.items.is_empty());
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    later(&test, 5).await;
    assert_eq!(filed(&test), [""]);
}

#[tokio::test]
async fn the_dashboard_hears_every_hour_that_notes_are_coming() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    write(&test).await;
    let said = || test.dashboard.edit(|state| state.note_states.clone());
    later(&test, 5).await;
    assert_eq!(said(), [], "the draft itself said so");
    for _ in 0..3 {
        later(&test, 60).await;
    }
    assert_eq!(said(), [Recording::Processing; 3]);
}

#[tokio::test]
async fn after_a_day_unsent_notes_are_gone_and_the_dashboard_hears_it_when_it_is_back() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    for _ in 0..23 {
        later(&test, 60).await;
    }
    assert!(is_waiting(&test).await && unsent(&test).await.is_some());
    // Not an hour later, but when the day is over.
    later(&test, 55).await;
    assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
    assert!(dms(&test).last().unwrap().starts_with("Dobby couldn't make the notes"));
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    assert_eq!(draft(&test).reason, None);
    later(&test, 60).await;
    let here = draft(&test);
    assert_eq!((here.note.recording, here.result), (Some(Recording::Failed), None));
    let said = test.dashboard.edit(|state| state.note_states.len());
    later(&test, 60).await;
    assert_eq!(test.dashboard.edit(|state| state.note_states.len()), said, "once");
}

#[tokio::test]
async fn a_deleted_channel_ends_the_draft_too() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    test.app.receive(DiscordEvent::ChannelDeleted { channel: HERE.id }).await;
    assert_eq!(unsent(&test).await, None);
    write(&test).await;
    let here = draft(&test);
    assert_eq!((here.note.recording, here.result), (Some(Recording::Failed), None));
    assert_eq!(here.reason, Some("The channel was deleted before Dobby had written the notes."));
}

/// How the work for a meeting ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Filed,
    GivenUp,
    Deleted,
}

#[tokio::test]
async fn nothing_that_people_wrote_or_dobby_noted_is_stored_however_it_ends() {
    for how in [End::Filed, End::GivenUp, End::Deleted] {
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
        match how {
            End::Filed => {}
            End::GivenUp => test.clock.advance(SignedDuration::from_hours(24)),
            End::Deleted => test.dashboard.edit(|state| state.meeting_notes.clear()),
        }
        written(&test, "", &[(1, "The zanzibar plan is on")]);
        later(&test, 5).await;
        assert!(!is_waiting(&test).await && !is_stored().await, "{how:?}");
        let has_notes = test
            .dashboard
            .edit(|state| state.meeting_notes.iter().any(|here| here.result.is_some()));
        assert_eq!(has_notes, how == End::Filed);
        let said = test
            .discord
            .edit(|state| state.sent.iter().any(|sent| sent.message.text().contains("zanzibar")));
        assert!(!said, "nor does Discord get it: {how:?}");
    }
}
