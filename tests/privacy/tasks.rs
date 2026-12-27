//! Tasks stay with the people they are about: nobody but an officer is asked, nobody hears of someone
//! else's tasks, and the digest tells only what all its readers can see.

use dobby_app::{
    features,
    features::{
        digest::DigestPlan,
        tasks::{MeetingTasks, NotedTask, Outcome, propose_from_notes},
    },
    jobs::{JobRunner, Runner},
};
use dobby_core::{
    clock::Clock,
    ids::{ChannelId, MessageId, UserId},
    ports::discord::{ChannelInfo, ChannelPlace, Destination, Member, MessageRef, PostedMessage},
    schedule::Weekday,
    visibility::{ChannelAccess, Place},
};
use dobby_store::{
    DecisionStatus, Fingerprint, NewClaim, NewDecision, NewTopic, meetings::NewMeeting,
};
use dobby_testkit::TestApp;
use jiff::{ToSpan, civil::time};
use std::time::Duration;

const SECRET: ChannelId = ChannelId::new(31);
const READER: UserId = UserId::new(5);

async fn work(test: &TestApp) {
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    while runner.tick(&test.app).await.unwrap() {}
}

#[tokio::test]
async fn a_task_reaches_its_owner_and_no_one_else() {
    let features = [
        features::tasks::features(),
        features::reminders::features(),
        features::digest::features(),
    ];
    let test = TestApp::new(&features.into_iter().flatten().collect::<Vec<_>>()).await;
    let (app, store) = (&test.app, &test.app.services.store);
    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    test.discord.edit(|state| {
        let guest =
            Member { user: TestApp::STRANGER, display_name: "Guest".into(), roles: [].into() };
        state.members.insert(TestApp::STRANGER, guest);
        let name = "board".into();
        state.channels = vec![ChannelInfo { id: SECRET, name, category: None }];
        // Both read the digest. Only the officer sees where the meeting was.
        for (person, channel) in [
            (TestApp::OFFICER, TestApp::CHANNEL),
            (READER, TestApp::CHANNEL),
            (TestApp::OFFICER, SECRET),
        ] {
            state.access.insert((person, channel), access);
        }
    });
    let plan =
        DigestPlan { channel: TestApp::CHANNEL, day: Weekday::Monday, time: time(9, 0, 0, 0) };
    let changes = DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap();
    store.settings().apply(changes, None, app.now()).await.unwrap();
    work(&test).await;

    let organizer = TestApp::OFFICER;
    let place = ChannelPlace { id: SECRET, parent: None };
    let (title, target, now) = ("Weekly".into(), None, app.now());
    let (started_at, ends_at) = (now, now);
    let weekly = NewMeeting { organizer, place: Some(place), title, target, started_at, ends_at };
    let meeting = store.meetings().open(weekly);
    let noted = |title: &str, owner| NotedTask {
        title: title.into(),
        owner: Some(owner),
        due: Some("2026-12-29".parse().unwrap()),
        event: None,
        sources: vec![],
    };
    let found = MeetingTasks {
        meeting: meeting.await.unwrap().unwrap(),
        organizer,
        place: Some(ChannelPlace { id: SECRET, parent: Some(SECRET) }),
        remembered_since: None,
        tasks: vec![noted("zanzibar", organizer), noted("quokka", TestApp::STRANGER)],
    };
    let outcomes = propose_from_notes(app, found).await.unwrap();
    assert!(matches!(outcomes[..], [Outcome::Offered(_), Outcome::Refused(_)]));
    let waiting = store.tasks().list(organizer, app.now()).await.unwrap().waiting;
    let today = "2026-12-26".parse().unwrap();
    store.tasks().answer(waiting[0].key, organizer, true, today, app.now()).await.unwrap();

    for _ in 0..24 * 5 {
        test.clock.set(test.clock.now() + 1.hour());
        work(&test).await;
    }
    test.discord.edit(|state| {
        assert_eq!(state.sent.len(), 2, "the day before and the day");
        for sent in &state.sent {
            assert_eq!(sent.to, Destination::Person(organizer));
            assert!(!sent.message.text().contains("quokka"));
        }
    });
}

#[tokio::test]
async fn the_digest_tells_only_decisions_that_all_its_readers_can_see() {
    let test = TestApp::new(&features::digest::features()).await;
    let (app, store) = (&test.app, &test.app.services.store);
    let (public, private) = (ChannelId::new(32), ChannelId::new(33));
    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    test.discord.edit(|state| {
        for (person, channel) in [
            (TestApp::OFFICER, TestApp::CHANNEL),
            (READER, TestApp::CHANNEL),
            (TestApp::OFFICER, SECRET),
        ] {
            state.access.insert((person, channel), access);
        }
        // Both hang on the digest's channel, and only the officer is in the private one.
        state.threads.insert(public, (TestApp::CHANNEL, None));
        state.threads.insert(private, (TestApp::CHANNEL, None));
        for (person, is_member) in [(TestApp::OFFICER, true), (READER, false)] {
            let place = Place::PrivateThread { is_member, manage_threads: false };
            state.access.insert((person, private), ChannelAccess { place, ..access });
        }
    });
    let plan =
        DigestPlan { channel: TestApp::CHANNEL, day: Weekday::Monday, time: time(9, 0, 0, 0) };
    let changes = DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap();
    store.settings().apply(changes, None, app.now()).await.unwrap();
    work(&test).await;

    let remembered = [TestApp::CHANNEL, SECRET].into();
    store.channels().remember(remembered, TestApp::OFFICER, app.now()).await.unwrap();
    let of_channel = Some(TestApp::CHANNEL);
    for (id, channel, parent, subject, status) in [
        (11, TestApp::CHANNEL, None, "mixer", DecisionStatus::Decided),
        (12, SECRET, None, "zanzibar", DecisionStatus::Decided),
        (13, public, of_channel, "banner", DecisionStatus::Proposed),
        (14, private, of_channel, "quokka", DecisionStatus::Decided),
    ] {
        let at = MessageRef { channel, message: MessageId::new(id) };
        let message = PostedMessage { at, parent, ..TestApp::posted(id, subject) };
        let read = vec![(at.message, Fingerprint::of(&message))];
        store.messages().save(vec![message], app.now()).await.unwrap();
        let sources = vec![at.message];
        let topic = NewTopic {
            title: subject.into(),
            claims: vec![NewClaim { text: subject.into(), sources: sources.clone() }],
            decisions: vec![NewDecision {
                subject: subject.into(),
                value: "May 9".into(),
                status,
                sources,
            }],
        };
        let now = app.now();
        let quiet = store.messages().to_summarize(now, now, now).await.unwrap()[0];
        assert_eq!(quiet.channel, channel);
        store.topics().add(quiet, read, vec![topic], app.now()).await.unwrap().unwrap();
    }
    test.clock.set("2026-12-28T17:00:00Z".parse().unwrap());
    work(&test).await;
    test.discord.edit(|state| {
        let [post] = &state.sent[..] else { panic!("{} posts", state.sent.len()) };
        assert_eq!(post.to, Destination::Channel(TestApp::CHANNEL));
        assert_eq!(
            post.message.text(),
            "**Weekly digest**\n\n**Decided**\n- banner: May 9 (proposed)\n- mixer: May 9"
        );
    });
}
