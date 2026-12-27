//! Tasks stay with the people they are about: nobody but an officer is asked, nobody hears of someone
//! else's tasks, and the digest tells only what all its readers can see.

use dobby_app::{
    command::Answer,
    features,
    features::digest::DigestPlan,
    jobs::{JobRunner, Runner},
    router::{Plan, Request, RequestKind},
};
use dobby_core::{
    clock::Clock,
    ids::{ChannelId, GuildId, MessageId, UserId},
    output::Visibility,
    ports::discord::{ChannelInfo, Destination, Member, MessageRef, PostedMessage},
    schedule::Weekday,
    visibility::{ChannelAccess, Place},
};
use dobby_store::{DecisionStatus, Fingerprint, NewClaim, NewDecision, NewTopic};
use dobby_testkit::TestApp;
use jiff::{ToSpan, civil::time};
use std::time::Duration;
use twilight_model::{
    application::interaction::application_command::{CommandDataOption, CommandOptionValue},
    id::Id,
};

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
    let add = async |title: &str, owner: UserId| {
        let option = |name: &str, value| CommandDataOption { name: name.into(), value };
        let text = |text: &str| CommandOptionValue::String(text.into());
        let options = vec![
            option("title", text(title)),
            option("due", text("2026-12-29")),
            option("owner", CommandOptionValue::User(Id::new(owner.get()))),
        ];
        let options = vec![option("new", CommandOptionValue::SubCommand(options))];
        let request = Request {
            user: organizer,
            roles: Some([TestApp::OFFICER_ROLE].into()),
            channel: SECRET,
            parent: None,
            guild: Some(GuildId::new(9)),
            kind: RequestKind::Command { name: "task".into(), options, resolved: None },
        };
        let Plan::Reply(Visibility::Private, run) = app.plan(request).await else {
            panic!("the reply is not private")
        };
        match run.run(app).await {
            Answer::Message(message) | Answer::Private(message) => message.text(),
            Answer::Handled => panic!("a command always replies"),
        }
    };
    let own = add("zanzibar", organizer).await;
    assert!(own.starts_with("Yours: #1 **zanzibar**"), "{own}");
    let refused = add("quokka", TestApp::STRANGER).await;
    assert!(refused.contains("Only officers can have tasks."), "{refused}");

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
