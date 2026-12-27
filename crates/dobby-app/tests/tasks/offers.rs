//! `/task`, offering a task and answering, and what the meetings lane uses.

use crate::world::{ADA, GUEST, ROBIN, SAM, World, message, person, refusal, text};
use dobby_app::{
    app::ACCESS_POLICY,
    features::tasks::{MeetingTasks, NotedTask, Outcome, propose_from_notes},
};
use dobby_core::{
    ErrorKind,
    access::AccessPolicy,
    ids::{ChannelId, MessageId, RoleId, TaskId, UserId},
    ports::{
        dashboard::{Event, EventStatus, Officer},
        discord::{ChannelPlace, DiscordEvent, MessageRef},
    },
};
use dobby_store::{Fingerprint, Store, meetings::NewMeeting};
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
async fn a_proposed_task_is_asked_by_one_dm_and_counts_once_accepted() {
    let world = World::new().await;
    let reply = world.propose(SAM, ROBIN, "Book the room", "tomorrow").await;
    assert_eq!(
        reply,
        "Proposed to Robin: #1 **Book the room**, due tomorrow.\nIt counts once they accept. \
         Dobby asks them by DM now."
    );
    world.propose(SAM, ROBIN, "Order pizza", "Jan 9").await;
    world.work().await;
    world.work().await;
    let [dm] = world.dms(ROBIN).try_into().unwrap();
    assert_eq!(
        dm.text(),
        "Will you take these tasks?\n- #1 **Book the room**, due tomorrow (proposed by Sam <@1>)\n\
         - #2 **Order pizza**, due Sat, Jan 9, 2027 (proposed by Sam <@1>)\n\n\
         If you accept, Dobby reminds you by DM the day before and on the day. The weekly digest \
         can list it."
    );
    assert_eq!(world.test.messages_sent(), 1);

    // Sam can't answer for Robin.
    let other = refusal(world.press(SAM, &dm, "Accept #1").await);
    assert_eq!(other, "You don't have access to that.");
    let after = message(world.press(ROBIN, &dm, "Accept #1").await);
    assert_eq!(
        after.text(),
        "You took **Book the room**.\n\n**Waiting for your answer**\n\
         - #2 **Order pizza**, due Sat, Jan 9, 2027 (proposed by Sam <@1>)\n\n\
         **Your tasks**\n- #1 **Book the room**, due tomorrow"
    );
    let again = refusal(world.press(ROBIN, &dm, "Accept #1").await);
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
    assert_eq!(world.test.messages_sent(), 1);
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
    world.work().await;
    let dm = world.dms(ROBIN)[0].text();
    assert!(
        dm.contains(r"#1 **\*\*Pay\*\* \<@4\> \`now\`**, due tomorrow (proposed by Sam <@1>)"),
        "{dm}"
    );
}

#[tokio::test]
async fn offers_wait_for_the_morning() {
    let world = World::new().await;
    world.set("2026-12-27T05:00:00Z");
    let reply = world.propose(SAM, ROBIN, "Book the room", "Dec 30").await;
    assert!(reply.ends_with("Dobby asks them by DM after 9:00."), "{reply}");
    world.work().await;
    world.set("2026-12-27T16:59:00Z");
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
    // Off all day, and back at night: it waits for the next morning.
    world.set("2026-12-28T06:00:00Z");
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1);
}

#[tokio::test]
async fn someone_who_wants_no_dms_or_closed_them_gets_none() {
    let world = World::new().await;
    let off = world.task(ROBIN, "reminders", &[("on", CommandOptionValue::Boolean(false))]).await;
    assert!(off.text().starts_with("Dobby sends you no more DMs about tasks."));
    let reply = world.propose(SAM, ROBIN, "Book the room", "tomorrow").await;
    assert!(
        reply.ends_with("Dobby can't DM them, so ask them to look in `/task list`."),
        "{reply}"
    );
    world.test.discord.edit(|state| state.closed_dms.insert(ADA));
    world.propose(SAM, ADA, "Order pizza", "tomorrow").await;
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
    // Whoever waits for an answer sees that they haven't heard of it.
    let waiting = world.task(SAM, "list", &[]).await.text();
    for name in ["Robin", "Ada"] {
        let line = format!("({name} hasn't answered yet; Dobby can't DM them)");
        assert!(waiting.contains(&line), "{waiting}");
    }

    // They can still answer in the server. Closed DMs are not tried again, even once they are open.
    let list = world.task(ROBIN, "list", &[]).await;
    message(world.press(ROBIN, &list, "Accept #1").await);
    world.test.discord.edit(|state| state.closed_dms.clear());
    world.set("2026-12-26T19:00:00Z");
    let reply = world.propose(SAM, ADA, "Print posters", "tomorrow").await;
    assert!(reply.ends_with("`/task list`."), "{reply}");
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
    world.task(ADA, "reminders", &[("on", CommandOptionValue::Boolean(true))]).await;
    world.set("2026-12-26T19:01:00Z");
    world.propose(SAM, ADA, "Call the caterer", "tomorrow").await;
    world.work().await;
    let [dm] = world.dms(ADA).try_into().unwrap();
    // The one that was tried counts as sent. It is in her list.
    assert!(dm.text().contains("Print posters") && !dm.text().contains("Order pizza"));
    message(world.press(ADA, &dm, "Stop these DMs").await);
    world.set("2026-12-26T19:02:00Z");
    world.propose(SAM, ADA, "Buy tape", "tomorrow").await;
    world.work().await;
    assert_eq!(world.dms(ADA).len(), 1);
}

#[tokio::test]
async fn an_offer_is_sent_again_only_if_it_certainly_was_not_sent() {
    let world = World::new().await;
    world.propose(SAM, ROBIN, "Book the room", "tomorrow").await;
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::RateLimited));
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 0);
    world.set("2026-12-26T18:01:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1);

    world.set("2026-12-26T21:01:00Z");
    world.propose(SAM, ROBIN, "Order pizza", "tomorrow").await;
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Timeout));
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1);
    world.set("2026-12-27T18:00:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1, "it may have arrived");
    let list = world.task(ROBIN, "list", &[]).await.text();
    assert!(list.contains("Order pizza"));
}

#[tokio::test]
async fn a_long_offer_is_not_repeated_when_a_part_of_it_may_have_arrived() {
    let world = World::new().await;
    for person in [SAM, ADA] {
        for _ in 0..5 {
            let reply = world.propose(person, ROBIN, &"*".repeat(80), "tomorrow").await;
            assert!(reply.contains("Robin"), "{reply}");
        }
    }
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::RateLimited));
    world.work().await;
    world.set("2026-12-27T18:00:00Z");
    world.work().await;
    assert!(world.dms(ROBIN).is_empty(), "the first part may be there already");
    let list = world.task(ROBIN, "list", &[]).await;
    assert!(list.split().len() > 1 && list.text().contains("#10"), "{}", list.text());
}

#[tokio::test]
async fn a_person_gets_one_dm_with_offers_in_three_hours_whoever_they_are_from() {
    let world = World::new().await;
    world.propose(SAM, ROBIN, "Book the room", "Jan 9").await;
    world.work().await;
    world.set("2026-12-26T18:10:00Z");
    let reply = world.propose(SAM, ROBIN, "Order pizza", "Jan 9").await;
    assert!(reply.ends_with("Dobby asks them by DM after 13:00."), "{reply}");
    world.propose(ADA, ROBIN, "Print posters", "Jan 9").await;
    world.set("2026-12-26T20:59:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1);
    world.set("2026-12-26T21:00:00Z");
    world.work().await;
    let [_, second] = world.dms(ROBIN).try_into().unwrap();
    assert!(second.text().contains("Order pizza") && second.text().contains("Print posters"));

    // 20:30 and three hours is at night.
    world.set("2026-12-27T04:30:00Z");
    world.propose(SAM, ROBIN, "Buy tape", "Jan 9").await;
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 3);
    let reply = world.propose(ADA, ROBIN, "Call the caterer", "Jan 9").await;
    assert!(reply.ends_with("after 9:00."), "{reply}");
    world.set("2026-12-27T07:30:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 3);
    world.set("2026-12-27T17:00:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 4);
}

#[tokio::test]
async fn deleting_tasks_or_asking_again_sends_no_more_dms() {
    let world = World::new().await;
    let number = ("number", CommandOptionValue::Integer(1));
    for _ in 0..5 {
        world.propose(SAM, ROBIN, "Call me now", "Jan 9").await;
        world.work().await;
        let reply = world.task(SAM, "remove", std::slice::from_ref(&number)).await.text();
        assert_eq!(reply, "Task #1 **Call me now** is deleted.");
    }
    let refused = world.propose(SAM, ROBIN, "Call me now", "Jan 9").await;
    assert!(refused.contains("as many tasks as you can in a day"), "{refused}");
    assert_eq!(world.dms(ROBIN).len(), 1);

    let options = [("title", text("Book the room")), ("due", text("Jan 9"))];
    world.task(SAM, "new", &options).await;
    let again = async || {
        world.task(SAM, "reassign", &[number.clone(), ("owner", person(ADA))]).await.text()
    };
    assert!(again().await.starts_with("Offered to Ada"));
    assert_eq!(again().await, "You already asked them.");
    world.work().await;
    let dm = world.dms(ADA).remove(0);
    message(world.press(ADA, &dm, "Decline #1").await);
    assert_eq!(again().await, "They said no to this task.");
    world.set("2026-12-27T18:00:00Z");
    world.work().await;
    assert_eq!(world.dms(ADA).len(), 1);
}

#[tokio::test]
async fn an_offer_waits_out_a_long_trouble_at_discord() {
    let world = World::new().await;
    world.propose(SAM, ROBIN, "Book the room", "Jan 9").await;
    // The job's own three tries.
    for time in ["18:00", "18:01", "18:05"] {
        world.set(&format!("2026-12-26T{time}:00Z"));
        world.test.discord.fail_next(ErrorKind::Unavailable);
        world.work().await;
    }
    world.set("2026-12-26T19:04:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 0);
    world.set("2026-12-26T19:05:00Z");
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1);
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
    // The DM has to name who asks, so it waits.
    world.test.discord.edit(|state| state.member_lookups_left = Some(1));
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 0);
    world.test.discord.edit(|state| state.member_lookups_left = None);
    world.set("2026-12-26T18:01:00Z");
    world.work().await;
    assert!(world.dms(ROBIN)[0].text().contains("(proposed by Sam <@1>)"));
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
async fn an_offer_from_before_a_restore_is_not_sent_again() {
    let world = World::new().await;
    world.propose(SAM, ROBIN, "Book the room", "tomorrow").await;
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.sqlite3");
    world.app.services.store.backup(&copy).await.unwrap();
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1);

    world.set("2026-12-26T18:30:00Z");
    let store = Store::open(&copy).unwrap();
    store.finish_restore(world.app.now()).await.unwrap();
    let world = world.restart(store);
    world.work().await;
    assert_eq!(world.dms(ROBIN).len(), 1, "it was sent before the restore");
    world.set("2026-12-26T18:31:00Z");
    world.propose(SAM, ROBIN, "Order pizza", "tomorrow").await;
    world.work().await;
    let dms = world.dms(ROBIN);
    assert!(dms.len() == 2 && !dms[1].text().contains("Book the room"));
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
    world.work().await;
    let dm = world.dms(ROBIN).remove(0);
    assert!(dm.text().contains("(Sam <@1> asks you to take it over)"), "{}", dm.text());
    let stolen = refusal(world.press(ROBIN, &list, "Done #1").await);
    assert_eq!(stolen, "You don't have access to that.");
    message(world.press(ROBIN, &dm, "Decline #1").await);
    assert!(world.task(SAM, "list", &[]).await.text().contains("(Robin said no)"));

    world.set("2026-12-26T18:05:00Z");
    let number = ("number", CommandOptionValue::Integer(1));
    let reply = world.task(SAM, "reassign", &[number.clone(), ("owner", person(ADA))]).await.text();
    assert!(reply.contains("It stays yours until they accept."), "{reply}");
    for (who, to) in [(ROBIN, ADA), (SAM, GUEST), (SAM, SAM)] {
        let reply = world.task(who, "reassign", &[number.clone(), ("owner", person(to))]).await;
        assert!(!reply.text().contains("Offered"), "{}", reply.text());
    }
    world.work().await;
    let dm = world.dms(ADA).remove(0);
    message(world.press(ADA, &dm, "Accept #1").await);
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
async fn notes_become_offers_once_and_an_unclear_owner_is_asked_about() {
    let world = World::new().await;
    let meetings = world.app.services.store.meetings();
    let now = world.app.now();
    let weekly = NewMeeting {
        organizer: SAM,
        place: None,
        title: "Weekly".into(),
        target: None,
        started_at: now,
        ends_at: now,
    };
    let meeting = meetings.open(weekly).await.unwrap().unwrap();
    let noted = |title: &str, owner| NotedTask {
        title: title.into(),
        owner,
        due: Some("2026-12-30".parse().unwrap()),
        event: None,
        sources: vec![(MessageId::new(11), Fingerprint::of(&TestApp::posted(11, "")))],
    };
    let found = || MeetingTasks {
        meeting,
        organizer: SAM,
        place: Some(ChannelPlace { id: TestApp::CHANNEL, parent: None }),
        remembered_since: None,
        tasks: vec![
            noted("Book the room", Some(ROBIN)),
            noted("Order pizza", None),
            noted("See https://evil.example", Some(ROBIN)),
            noted("Print posters", Some(GUEST)),
            NotedTask { due: Some("2026-12-01".parse().unwrap()), ..noted("Late", Some(ROBIN)) },
            NotedTask { due: None, ..noted("Write the recap", Some(SAM)) },
        ],
    };
    // A thread has to come with its parent, and messages with their channel.
    let thread = |parent| Some(ChannelPlace { id: ChannelId::new(70), parent });
    for place in [thread(None), thread(Some(ChannelId::new(71))), None] {
        let unknown = propose_from_notes(&world.app, MeetingTasks { place, ..found() }).await;
        assert_eq!(unknown.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    // Turned off while the notes were being made.
    let forgotten = MeetingTasks { remembered_since: Some(world.app.now()), ..found() };
    let outcomes = propose_from_notes(&world.app, forgotten).await.unwrap();
    assert!(matches!(outcomes[0], Outcome::Refused(why) if why.contains("doesn't remember")));
    world.test.discord.fail_next(ErrorKind::Unavailable);
    assert!(propose_from_notes(&world.app, found()).await.is_err());
    let outcomes = propose_from_notes(&world.app, found()).await.unwrap();
    assert!(matches!(outcomes[0], Outcome::Offered(_)));
    assert_eq!(outcomes[1], Outcome::NeedsOwner);
    for refused in &outcomes[2..5] {
        assert!(matches!(refused, Outcome::Refused(_)), "{refused:?}");
    }
    assert!(matches!(outcomes[5], Outcome::Offered(_)), "also the organizer has to accept");
    world.set("2026-12-26T18:01:00Z");
    let again = propose_from_notes(&world.app, found()).await.unwrap();
    assert_eq!((again[0], again[5]), (Outcome::AlreadyOffered, Outcome::AlreadyOffered));
    world.work().await;
    let [dm] = world.dms(ROBIN).try_into().unwrap();
    assert!(dm.text().contains("(proposed by Sam <@1> after a meeting)"), "{}", dm.text());
    let own = world.dms(SAM).remove(0);
    assert!(own.text().contains("#2 **Write the recap**, no due date"), "{}", own.text());

    // A deleted source takes the open offer with it.
    let at = MessageRef { channel: TestApp::CHANNEL, message: MessageId::new(11) };
    let mut preview = TestApp::posted(11, "Robin books the room");
    world.app.receive(DiscordEvent::Edited(preview.clone())).await;
    assert!(world.task(ROBIN, "list", &[]).await.text().contains("Book the room"));
    message(world.press(SAM, &own, "Accept #2").await);
    preview.edited_at = Some(world.app.now());
    world.app.receive(DiscordEvent::Edited(preview)).await;
    let deleted = DiscordEvent::Deleted { channel: at.channel, messages: vec![at.message] };
    world.app.receive(deleted).await;
    world.app.receive(DiscordEvent::ChannelDeleted { channel: at.channel }).await;
    assert!(!world.task(ROBIN, "list", &[]).await.text().contains("Book the room"));
    assert!(world.task(SAM, "list", &[]).await.text().contains("Write the recap"));
    assert_eq!(refusal(world.press(ROBIN, &dm, "Accept #1").await), "That task is gone.");
}
