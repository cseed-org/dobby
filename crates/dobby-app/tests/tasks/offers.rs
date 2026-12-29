//! `/task`, offering a task and answering.

use crate::world::{ADA, GUEST, ROBIN, SAM, World, message, person, refusal, text};
use dobby_app::app::ACCESS_POLICY;
use dobby_core::{
    ErrorKind,
    access::AccessPolicy,
    ids::{MessageId, RoleId, TaskId, UserId},
    ports::{
        dashboard::{Event, EventStatus, Officer},
        discord::{ChannelPlace, DiscordEvent},
    },
};
use dobby_store::{Fingerprint, tasks::NewTask};
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use twilight_model::application::interaction::application_command::CommandOptionValue;

#[tokio::test]
async fn a_task_for_yourself_is_yours_at_once_and_sends_nothing() {
    let world = World::new().await;
    let options = [("title", text("Book the room")), ("due", text("Dec 30"))];
    let reply = world.task(SAM, "new", &options).await.text();
    assert!(reply.starts_with("Yours: #1 **Book the room**, due Wed, Dec 30."), "{reply}");
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
    let list = world.task(SAM, "list", &[]).await;
    assert_eq!(list.text(), "**Your tasks**\n- #1 **Book the room**, due Wed, Dec 30");
    let empty = world.task(ROBIN, "list", &[]).await.text();
    assert_eq!(empty, "You have no open tasks. `/task new` adds one.");
}

#[tokio::test]
async fn a_proposed_task_waits_in_the_list_and_counts_once_accepted() {
    let world = World::new().await;
    let reply = world.propose(SAM, ROBIN, "Book the room", "tomorrow").await;
    assert_eq!(
        reply,
        "Proposed to Robin: #1 **Book the room**, due tomorrow.\nIt counts once they accept. \
         Dobby doesn't notify them. It is in their `/task list`, so tell them yourself."
    );
    world.propose(SAM, ROBIN, "Order pizza", "Jan 9").await;
    let list = world.task(ROBIN, "list", &[]).await;
    assert_eq!(
        list.text(),
        "**Waiting for your answer**\n\
         - #1 **Book the room**, due tomorrow (proposed by Sam <@1>)\n\
         - #2 **Order pizza**, due Sat, Jan 9, 2027 (proposed by Sam <@1>)\n\
         If you accept, Dobby reminds you by DM the day before and on the day. The weekly digest \
         can list it."
    );

    // Sam can't answer for Robin.
    let other = refusal(world.press(SAM, &list, "Accept #1").await);
    assert_eq!(other, "You don't have access to that.");
    let after = message(world.press(ROBIN, &list, "Accept #1").await);
    assert_eq!(
        after.text(),
        "You took **Book the room**.\n\n**Waiting for your answer**\n\
         - #2 **Order pizza**, due Sat, Jan 9, 2027 (proposed by Sam <@1>)\n\
         If you accept, Dobby reminds you by DM the day before and on the day. The weekly digest \
         can list it.\n\n\
         **Your tasks**\n- #1 **Book the room**, due tomorrow"
    );
    let again = refusal(world.press(ROBIN, &list, "Accept #1").await);
    assert_eq!(again, "That was already handled.");
    message(world.press(ROBIN, &after, "Decline #2").await);
    let list = world.task(SAM, "list", &[]).await.text();
    assert_eq!(
        list,
        "**You proposed**\n- #1 **Book the room**, due tomorrow (Robin took it)\n\
         - #2 **Order pizza**, due Sat, Jan 9, 2027 (Robin said no)"
    );
    let done = message(world.press(ROBIN, &after, "Done #1").await);
    assert_eq!(done.text(), "Done: **Book the room**.");
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0, "Sam hears of the answers in the list only");
}

#[tokio::test]
async fn an_offer_sends_nobody_a_dm_also_later() {
    let world = World::new().await;
    world.propose(SAM, ROBIN, "Book the room", "2027-03-01").await;
    let options = [("title", text("Order pizza")), ("due", text("2027-03-01"))];
    world.task(SAM, "new", &options).await;
    let number = ("number", CommandOptionValue::Integer(2));
    let reply = world.task(SAM, "reassign", &[number, ("owner", person(ADA))]).await.text();
    assert_eq!(
        reply,
        "Offered to Ada: #2 **Order pizza**, due Mon, Mar 1, 2027.\nIt stays yours until they \
         accept. Dobby doesn't notify them. It is in their `/task list`, so tell them yourself."
    );
    // At night, in the morning, and days after.
    for time in ["2026-12-27T06:00:00Z", "2026-12-27T17:00:00Z", "2026-12-30T20:00:00Z"] {
        world.work().await;
        world.set(time);
        world.work().await;
        assert_eq!(world.test.messages_sent(), 0, "{time}");
    }
    for (who, title) in [(ROBIN, "Book the room"), (ADA, "Order pizza")] {
        assert!(world.task(who, "list", &[]).await.text().contains(title));
    }
}

#[tokio::test]
async fn an_answer_to_a_command_says_that_offers_wait() {
    let world = World::new().await;
    let add = async |title: &str| {
        let options = [("title", text(title)), ("due", text("Jan 9"))];
        world.task(ROBIN, "new", &options).await.text()
    };
    assert!(!add("Buy tape").await.contains("offered to you"));
    world.propose(SAM, ROBIN, "Book the room", "Jan 9").await;
    let one = add("Call the caterer").await;
    assert!(one.ends_with("\n\n1 task is offered to you: `/task list`"), "{one}");
    world.propose(ADA, ROBIN, "Order pizza", "Jan 9").await;
    let number = ("number", CommandOptionValue::Integer(1));
    let two = world.task(ROBIN, "remove", &[number]).await.text();
    let expected = "Task #1 **Buy tape** is deleted.\n\n2 tasks are offered to you: `/task list`";
    assert_eq!(two, expected);
    // Nobody else reads of them.
    let sam = world.propose(SAM, ADA, "Print posters", "Jan 9").await;
    assert!(!sam.contains("offered to you"), "{sam}");
}

#[tokio::test]
async fn nobody_can_use_a_task_to_write_to_someone() {
    let world = World::new().await;
    // The command itself has the limit, and Discord doesn't let anyone type more.
    let long = world.propose(SAM, ROBIN, &"word ".repeat(30), "tomorrow").await;
    assert_eq!(long, "Dobby couldn't read that. Check it and try again.");
    for title in ["Look at https://evil.example", "a\u{200B}b", "  "] {
        let reply = world.propose(SAM, ROBIN, title, "tomorrow").await;
        assert!(reply.starts_with("A task's title") || reply.starts_with("That title"), "{reply}");
    }
    let guest = world.propose(SAM, GUEST, "Book the room", "tomorrow").await;
    assert_eq!(guest, "Only officers can have tasks. Choose someone else.");
    let unknown = world.propose(SAM, UserId::new(77), "Book the room", "tomorrow").await;
    assert_eq!(unknown, "Only officers can have tasks. Choose someone else.");
    let from_guest = world.propose(GUEST, ROBIN, "Book the room", "tomorrow").await;
    assert_eq!(from_guest, "You don't have access to that.");
    for due in ["3/4", "yesterday", "2026-12-25"] {
        let reply = world.propose(SAM, ROBIN, "Book the room", due).await;
        assert!(reply.contains("date"), "{reply}");
    }
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);

    // What looks like a mention or formatting is shown as typed.
    world.propose(SAM, ROBIN, "**Pay** <@4> `now`", "tomorrow").await;
    let list = world.task(ROBIN, "list", &[]).await.text();
    assert!(
        list.contains(r"#1 **\*\*Pay\*\* \<@4\> \`now\`**, due tomorrow (proposed by Sam <@1>)"),
        "{list}"
    );
}

#[tokio::test]
async fn someone_who_wants_no_dms_can_still_take_a_task() {
    let world = World::new().await;
    let off = world.task(ROBIN, "reminders", &[("on", CommandOptionValue::Boolean(false))]).await;
    assert!(off.text().starts_with("Dobby sends you no more DMs about tasks."));
    let reply = world.propose(SAM, ROBIN, "Book the room", "tomorrow").await;
    assert!(reply.ends_with("so tell them yourself."), "{reply}");
    let list = world.task(ROBIN, "list", &[]).await;
    let expected = "\nIf you accept, the weekly digest can list it.\n\nReminders are off. ";
    assert!(list.text().contains(expected), "{}", list.text());
    message(world.press(ROBIN, &list, "Accept #1").await);
    assert!(world.task(SAM, "list", &[]).await.text().ends_with("(Robin took it)"));
    let mute = world.task(ADA, "reminders", &[("on", CommandOptionValue::Boolean(true))]).await;
    assert!(mute.text().starts_with("Dobby sends you DMs about your tasks again"));
}

#[tokio::test]
async fn more_offers_than_have_buttons_can_all_be_taken() {
    let world = World::new().await;
    for from in [SAM, ADA] {
        for _ in 0..5 {
            let reply = world.propose(from, ROBIN, &"*".repeat(80), "Jan 9").await;
            assert!(reply.starts_with("Proposed to Robin"), "{reply}");
        }
    }
    let mut list = world.task(ROBIN, "list", &[]).await;
    assert!(list.split().len() > 1 && list.text().contains("#10"), "{}", list.text());
    for number in 1..=10 {
        list = message(world.press(ROBIN, &list, &format!("Accept #{number}")).await);
    }
    assert!(!list.text().contains("Waiting for your answer"), "{}", list.text());
}

#[tokio::test]
async fn deleting_tasks_or_asking_again_gets_around_no_limit() {
    let world = World::new().await;
    let number = ("number", CommandOptionValue::Integer(1));
    for _ in 0..5 {
        world.propose(SAM, ROBIN, "Call me now", "Jan 9").await;
        let reply = world.task(SAM, "remove", std::slice::from_ref(&number)).await.text();
        assert_eq!(reply, "Task #1 **Call me now** is deleted.");
    }
    let refused = world.propose(SAM, ROBIN, "Call me now", "Jan 9").await;
    assert!(refused.contains("as many tasks as you can in a day"), "{refused}");

    let options = [("title", text("Book the room")), ("due", text("Jan 9"))];
    world.task(SAM, "new", &options).await;
    let again = async || {
        world.task(SAM, "reassign", &[number.clone(), ("owner", person(ADA))]).await.text()
    };
    assert!(again().await.starts_with("Offered to Ada"));
    assert_eq!(again().await, "You already asked them.");
    let list = world.task(ADA, "list", &[]).await;
    message(world.press(ADA, &list, "Decline #1").await);
    assert_eq!(again().await, "They said no to this task.");
}

#[tokio::test]
async fn a_missing_name_does_not_hide_that_a_task_was_saved() {
    let world = World::new().await;
    // Discord still says that both are officers, and then stops answering.
    world.test.discord.edit(|state| state.member_lookups_left = Some(2));
    let reply = world.propose(SAM, ROBIN, "Book the room", "Jan 9").await;
    assert!(reply.starts_with("Proposed to them: #1 **Book the room**"), "{reply}");
    world.test.discord.edit(|state| state.member_lookups_left = Some(1));
    let list = world.task(SAM, "list", &[]).await.text();
    assert!(list.contains("(someone hasn't answered yet)"), "{list}");
    world.test.discord.edit(|state| state.member_lookups_left = Some(1));
    let list = world.task(ROBIN, "list", &[]).await.text();
    assert!(list.contains("(proposed by someone <@1>)"), "{list}");
}

#[tokio::test]
async fn an_admin_can_delete_what_someone_left_behind() {
    let world = World::new().await;
    let policy = AccessPolicy {
        officer: [TestApp::OFFICER_ROLE].into(),
        leadership: [RoleId::new(60)].into(),
        ..AccessPolicy::default()
    };
    let settings = world.app.services.store.settings();
    settings.set(&ACCESS_POLICY, &policy, None, world.app.now()).await.unwrap();
    let roles = |person, roles: &[RoleId]| {
        let roles = roles.iter().copied().collect();
        world.test.discord.edit(|state| state.members.get_mut(&person).unwrap().roles = roles);
    };
    roles(ADA, &[RoleId::new(60)]);
    let options = [("title", text("Book the room")), ("due", text("Jan 9"))];
    world.task(ROBIN, "new", &options).await;
    let remove = async |person| {
        let number = ("number", CommandOptionValue::Integer(1));
        world.task(person, "remove", &[number]).await.text()
    };
    let list = async |person| world.task(person, "list", &[]).await.text();
    assert!(remove(ADA).await.starts_with("You have no task with that number"), "Robin's own");
    assert!(!list(ADA).await.contains("Left behind"));

    roles(ROBIN, &[]);
    assert!(list(ADA).await.ends_with("\n- #1 **Book the room**, due Sat, Jan 9, 2027 (Robin)"));
    assert!(!list(SAM).await.contains("Left behind"));
    assert!(remove(SAM).await.starts_with("You have no task with that number"));
    assert_eq!(remove(ADA).await, "Task #1 **Book the room** is deleted.");
    assert!(!list(ADA).await.contains("Left behind"));

    // One that waits for an answer is in its proposer's list, until both have left.
    roles(ROBIN, &[TestApp::OFFICER_ROLE]);
    world.propose(SAM, ROBIN, "Order pizza", "Jan 9").await;
    roles(ROBIN, &[]);
    assert!(!list(ADA).await.contains("Left behind"));
    roles(SAM, &[]);
    assert!(list(ADA).await.ends_with("\n- #1 **Order pizza**, due Sat, Jan 9, 2027 (Robin)"));
    assert_eq!(remove(ADA).await, "Task #1 **Order pizza** is deleted.");
}

#[tokio::test]
async fn a_finished_task_is_deleted_after_30_days() {
    let world = World::new().await;
    let options = [("title", text("Book the room")), ("due", text("Jan 9"))];
    world.task(SAM, "new", &options).await;
    let list = world.task(SAM, "list", &[]).await;
    message(world.press(SAM, &list, "Done #1").await);
    let owner = async || world.app.services.store.tasks().owner(TaskId::new(1)).await.unwrap();
    for (time, left) in [("2027-01-24T18:00:00Z", Some(SAM)), ("2027-01-26T18:00:00Z", None)] {
        world.work().await;
        world.set(time);
        world.work().await;
        assert_eq!(owner().await, left, "{time}");
    }
}

#[tokio::test]
async fn a_task_is_handed_over_from_the_list_and_stays_until_accepted() {
    let world = World::new().await;
    let officer = |id: u64, name: &str| Officer {
        name: name.into(),
        ..FakeDashboard::officer(&format!("officer-{id}"), UserId::new(id))
    };
    world.test.dashboard.edit(|state| {
        // Two who left, one of them with the name of someone who is here.
        let left = [officer(7, "Lee"), officer(8, "Robin")];
        let left = left.map(|officer| Officer { active: false, ..officer });
        state.officers =
            vec![officer(1, "Sam"), officer(3, "Robin"), officer(5, "Kim"), officer(6, "kim")];
        state.officers.extend(left);
    });
    let options = [("title", text("Book the room")), ("due", text("Dec 30"))];
    world.task(SAM, "new", &options).await;
    let list = world.task(SAM, "list", &[]).await;
    let choice = message(world.press(SAM, &list, "Reassign #1").await);
    let labels: Vec<_> = choice.buttons().iter().map(|button| button.label.as_str()).collect();
    assert_eq!(
        labels,
        ["Robin", "Back"],
        "not Sam, no one who left, and neither of the two called Kim"
    );
    assert!(choice.text().contains("/task reassign number:1"));
    let after = message(world.press(SAM, &choice, "Robin").await).text();
    assert!(after.contains("Offered to Robin") && after.contains("you asked Robin"), "{after}");
    assert!(after.contains("Dobby doesn't notify them.") && choice.text().contains("notify them"));
    let offered = world.task(ROBIN, "list", &[]).await;
    let asks = "(Sam <@1> asks you to take it over)";
    assert!(offered.text().contains(asks), "{}", offered.text());
    let stolen = refusal(world.press(ROBIN, &list, "Done #1").await);
    assert_eq!(stolen, "You don't have access to that.");
    message(world.press(ROBIN, &offered, "Decline #1").await);
    assert!(world.task(SAM, "list", &[]).await.text().contains("(Robin said no)"));

    world.set("2026-12-26T18:05:00Z");
    let number = ("number", CommandOptionValue::Integer(1));
    let reply = world.task(SAM, "reassign", &[number.clone(), ("owner", person(ADA))]).await.text();
    assert!(reply.contains("It stays yours until they accept."), "{reply}");
    for (who, to) in [(ROBIN, ADA), (SAM, GUEST), (SAM, SAM)] {
        let reply = world.task(who, "reassign", &[number.clone(), ("owner", person(to))]).await;
        assert!(!reply.text().contains("Offered"), "{}", reply.text());
    }
    let offered = world.task(ADA, "list", &[]).await;
    message(world.press(ADA, &offered, "Accept #1").await);
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
    assert_eq!(
        world.task(SAM, "list", &[]).await.text(),
        "**You proposed**\n- #1 **Book the room**, due Wed, Dec 30 (Ada took it)"
    );
    assert!(world.task(ADA, "remove", &[number]).await.text().contains("is deleted"));

    // Without the dashboard, the command is still there.
    let options = [("title", text("Print posters")), ("due", text("Dec 30"))];
    world.task(SAM, "new", &options).await;
    let list = world.task(SAM, "list", &[]).await;
    world.test.dashboard.fail_next(ErrorKind::Unavailable);
    let choice = message(world.press(SAM, &list, "Reassign #1").await);
    assert_eq!(choice.buttons().len(), 1);
    let back = message(world.press(SAM, &choice, "Back").await);
    assert_eq!(back.text(), list.text());
}

#[tokio::test]
async fn a_task_can_be_snoozed_for_a_few_days() {
    let world = World::new().await;
    let options = [("title", text("Book the room")), ("due", text("Dec 30"))];
    world.task(SAM, "new", &options).await;
    let list = world.task(SAM, "list", &[]).await;
    let choice = message(world.press(SAM, &list, "Snooze #1").await);
    let labels: Vec<_> = choice.buttons().iter().map(|button| button.label.as_str()).collect();
    assert_eq!(labels, ["Tomorrow", "In 3 days", "In a week", "Back"]);
    let after = message(world.press(SAM, &choice, "In 3 days").await).text();
    assert!(after.ends_with("due Wed, Dec 30, snoozed until Tue, Dec 29"), "{after}");
    refusal(world.press(ROBIN, &choice, "In 3 days").await);
    refusal(world.press(ROBIN, &list, "Snooze #1").await);
}

#[tokio::test]
async fn an_event_is_taken_by_its_title_or_asked_about() {
    let world = World::new().await;
    world.test.dashboard.edit(|state| {
        state.officers = vec![FakeDashboard::officer("1", SAM)];
        let long = "word ".repeat(100);
        let titles =
            ["Spring mixer", "Winter mixer", "Demo day", "Demo Day", "a\u{200B}b", long.trim()];
        // The dashboard gives the latest first.
        let events = titles.iter().rev().map(|title| FakeDashboard::event(title, title));
        state.events = events.collect();
        let cancelled = FakeDashboard::event("gone", "Cancelled mixer");
        state.events.push(Event { status: EventStatus::Cancelled, ..cancelled });
    });
    let add = async |name: &str| {
        let options =
            [("title", text("Book the room")), ("due", text("Dec 30")), ("event", text(name))];
        world.task(SAM, "new", &options).await.text()
    };
    assert_eq!(
        add("mixer").await,
        "Which event? Nothing was saved. Use its full title:\n- Spring mixer\n- Winter mixer"
    );
    assert!(add("demo day").await.starts_with("Several upcoming events"));
    assert!(add("Picnic").await.starts_with("Dobby found no upcoming event"));
    world.test.dashboard.fail_next(ErrorKind::Unavailable);
    assert!(add("Spring mixer").await.contains("isn't answering"));
    assert!(world.task(SAM, "list", &[]).await.text().starts_with("You have no open tasks"));
    assert!(add("a\u{200B}b").await.contains("characters nobody can see"));
    assert!(world.task(SAM, "list", &[]).await.text().starts_with("You have no open tasks"));
    assert!(add("spring  Mixer").await.contains("due Wed, Dec 30, for Spring mixer."));
    // An event's title is no way to write to someone either.
    let long = add(&"word ".repeat(100)).await;
    assert!(long.contains("…") && long.chars().count() < 300, "{long}");
}

#[tokio::test]
async fn a_deleted_message_takes_the_open_offer_that_came_from_it() {
    let world = World::new().await;
    let (tasks, now) = (world.app.services.store.tasks(), world.app.now());
    let today = "2026-12-26".parse().unwrap();
    let mut keys = Vec::new();
    for title in ["Book the room", "Write the recap"] {
        let task = NewTask {
            title: title.into(),
            by: SAM,
            owner: ROBIN,
            due: None,
            event: None,
            place: Some(ChannelPlace { id: TestApp::CHANNEL, parent: None }),
            meeting: None,
            sources: vec![(MessageId::new(11), Fingerprint::of(&TestApp::posted(11, "")))],
            remembered_since: None,
        };
        keys.push(tasks.add(task, today, now).await.unwrap().unwrap());
    }
    tasks.answer(keys[1], ROBIN, true, today, now).await.unwrap();
    // Discord adds a preview, which is no change of the text.
    world.app.receive(DiscordEvent::Edited(TestApp::posted(11, "Robin books the room"))).await;
    assert!(world.task(ROBIN, "list", &[]).await.text().contains("Book the room"));
    let messages = vec![MessageId::new(11)];
    world.app.receive(DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages }).await;
    let list = world.task(ROBIN, "list", &[]).await.text();
    assert!(!list.contains("Book the room") && list.contains("Write the recap"), "{list}");
}
