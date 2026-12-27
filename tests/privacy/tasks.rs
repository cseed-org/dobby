//! Tasks stay with the people they are about: nobody but an officer is asked, nobody hears of someone
//! else's tasks, and the digest tells only what all its readers can see.

use dobby_app::{
    features,
    features::{
        digest::{DIGEST_CHANNEL, DIGEST_SCHEDULE},
        tasks::{MeetingTasks, NotedTask, Outcome, propose_from_notes},
    },
    jobs::{JobRunner, Runner},
};
use dobby_core::{
    clock::Clock,
    ids::{ChannelId, UserId},
    ports::discord::{ChannelInfo, ChannelPlace, Destination, Member},
    schedule::{Schedule, Weekday},
    visibility::{ChannelAccess, Place},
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
    let monday = Schedule::Week {
        zone: "America/Los_Angeles".into(),
        day: Weekday::Monday,
        time: time(9, 0, 0, 0),
    };
    let settings = store.settings();
    settings.set(&DIGEST_CHANNEL, &TestApp::CHANNEL, None, app.now()).await.unwrap();
    settings.set(&DIGEST_SCHEDULE, &monday, None, app.now()).await.unwrap();
    work(&test).await;

    let organizer = TestApp::OFFICER;
    let meeting = store.meetings().open(organizer, Some(SECRET), "Weekly".into(), app.now());
    let noted = |title: &str, owner| NotedTask {
        title: title.into(),
        owner: Some(owner),
        due: Some("2026-12-29".parse().unwrap()),
        event: None,
        sources: vec![],
    };
    let found = MeetingTasks {
        meeting: meeting.await.unwrap(),
        organizer,
        place: Some(ChannelPlace { id: SECRET, parent: Some(SECRET) }),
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
