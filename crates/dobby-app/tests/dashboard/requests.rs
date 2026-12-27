use super::{DM, LATER, OFFICER, World, all_features};
use dobby_app::{
    App, Caller, Registry, Services,
    agent::{self, PatternRedactor},
};
use dobby_core::{
    ErrorKind,
    access::AccessLevel,
    clock::Clock as _,
    ids::{ChannelId, UserId},
    ports::{
        dashboard::{ChangeKind, Changed, DesignStage, PurchaseStatus, Ref, RequestOptions},
        discord::{Destination, DiscordEvent, MessageRef, PostedMessage},
        model::{ModelReply, ModelToolCall},
    },
    redaction::FromModel,
};
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::sync::Barrier;

const PDF: &[u8] = b"%PDF-1.7 synthetic";

pub async fn world() -> World {
    let world = World::new().await;
    let choices = |names: &[&str]| -> Vec<Ref> {
        names.iter().map(|name| Ref { id: format!("id-{name}"), name: (*name).into() }).collect()
    };
    world.test.dashboard.edit(|state| {
        state.events.push(FakeDashboard::event("e1", "Synthetic mixer"));
        state.options = Some(RequestOptions {
            expense_accounts: choices(&["Food", "Supplies"]),
            funds: choices(&["Operating"]),
        });
    });
    world
}

/// Answers from message 10 on, up to the question about receipts.
pub async fn fill_in_purchase(world: &World) {
    let told = world.command("request", Some(("kind", "purchase"))).await;
    assert_eq!(told, "I sent you a DM. Answer the questions there.");
    let answers =
        ["1", "Pizza", "Synthetic Pizza", "skip", "3", "12.50", "4", "Food", "1", "1/9", "Dinner"];
    let mut last = String::new();
    for (id, answer) in (10..).zip(answers) {
        last = world.say(id, answer).await;
        assert!(last.contains(" of 12.**"), "{answer}: {last}");
    }
    assert!(last.contains("receipts"));
}

fn purchases(world: &World) -> Vec<(PurchaseStatus, u32)> {
    world
        .test
        .dashboard
        .edit(|state| state.purchases.iter().map(|(_, it)| (it.status, it.attachments)).collect())
}

fn dms(world: &World) -> Vec<String> {
    world.sent_to(Destination::Person(OFFICER))
}

#[tokio::test]
async fn a_purchase_goes_out_with_its_receipt_and_comes_back_with_news() {
    let world = world().await;
    fill_in_purchase(&world).await;
    assert!(world.send_file(30, "receipt.pdf", PDF).await.contains("1 of 5"));
    let card = world.say(31, "done").await;
    let expected = "Title: Pizza\nPaid by: you, and the club pays you back\n\
                    Shop: Synthetic Pizza\nPrice: 3 × $12.50\nTax and shipping: $4.00\n\
                    Total: $41.50\nKind of cost: Food\nFund: Operating\nEvent: Synthetic mixer\n\
                    Needed by: Jan 9, 2027\nReason: Dinner\nFile: receipt.pdf";
    assert!(card.contains(expected), "{card}");
    assert_eq!(purchases(&world), []);
    assert!(world.approve().await.contains("is on its way"));
    assert_eq!(purchases(&world), [(PurchaseStatus::Submitted, 1)]);
    let receipt = world.test.dashboard.edit(|state| state.receipts[0].1.clone());
    assert_eq!((receipt.content_type, &*receipt.bytes), ("application/pdf", PDF));

    // Where the list of changes begins, and then a decision.
    world.later(6).await;
    let before = dms(&world).len();
    let id = world.test.dashboard.edit(|state| {
        let purchase = &mut state.purchases[0].1;
        purchase.status = PurchaseStatus::Denied;
        purchase.comment = Some("Too much\nAsk again".into());
        purchase.id.clone()
    });
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    let news = dms(&world).split_off(before);
    assert_eq!(news.len(), 1);
    assert!(news[0].contains("(Pizza) was not approved."), "{news:?}");
    assert!(news[0].contains("> Too much\n> Ask again"));
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    assert_eq!(dms(&world).len(), before + 1, "each status is told once");
}

#[tokio::test]
async fn news_that_did_not_arrive_is_sent_again() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.say(31, "done").await;
    world.approve().await;
    world.later(6).await;
    let before = dms(&world).len();
    let id = world.test.dashboard.edit(|state| {
        state.purchases[0].1.status = PurchaseStatus::Approved;
        state.purchases[0].1.id.clone()
    });
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::RateLimited));
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    assert_eq!(dms(&world).len(), before);
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    assert_eq!(dms(&world).len(), before + 1);
}

#[tokio::test]
async fn a_request_from_elsewhere_is_not_dobbys_business() {
    let world = world().await;
    world.later(6).await;
    world.changed(ChangeKind::PurchaseRequest, "purchase-9").await;
    let reads = world.test.dashboard.edit(|state| state.reads.clone());
    assert!(!reads.iter().any(|(what, _)| what.starts_with("purchase")));
    assert_eq!(world.sent().len(), 0);
}

#[tokio::test]
async fn a_design_is_sent_and_followed() {
    let world = world().await;
    world.command("request", Some(("kind", "design"))).await;
    let answers = ["1", "Poster", "Big letters", "skip", "skip", "skip", "2"];
    for (id, answer) in (10..).zip(answers) {
        world.say(id, answer).await;
    }
    assert!(world.approve().await.contains("The designers have your request!"));
    world.later(6).await;
    let id = world.test.dashboard.edit(|state| {
        state.designs[0].1.stage = DesignStage::Delivered;
        state.designs[0].1.id.clone()
    });
    world.changed(ChangeKind::DesignRequest, &id).await;
    assert!(dms(&world).last().unwrap().contains("**Poster** is done!"));
}

#[tokio::test]
async fn nothing_is_sent_when_a_receipt_is_gone() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    world.say(31, "done").await;
    world.test.discord.edit(|state| state.posted.retain(|it| it.attachments.is_empty()));
    let answer = world.approve().await;
    assert!(answer.contains("nothing was sent") && answer.contains("once more"), "{answer}");
    assert_eq!(purchases(&world), []);
}

#[tokio::test]
async fn a_request_that_was_half_sent_says_so() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    world.say(31, "done").await;
    world.test.dashboard.edit(|state| state.fail_next_receipt = Some(ErrorKind::InvalidInput));
    let answer = world.approve().await;
    assert!(
        answer.contains("**PR-2027-001** is saved") && answer.contains("submit it"),
        "{answer}"
    );
    assert_eq!(purchases(&world), [(PurchaseStatus::Draft, 0)]);
}

#[tokio::test]
async fn only_real_receipts_are_taken() {
    let world = world().await;
    world.command("request", Some(("kind", "purchase"))).await;
    assert!(world.send_file(9, "receipt.pdf", PDF).await.contains("at the end"));
    world.say(10, "cancel").await;
    fill_in_purchase(&world).await;
    assert!(world.send_file(30, "receipt.pdf", b"MZ program").await.contains("only take PDF"));
    for id in 31..=35 {
        assert!(world.send_file(id, "receipt.pdf", PDF).await.contains("of 5"));
    }
    assert!(world.send_file(36, "receipt.pdf", PDF).await.contains("more than 5"));
}

#[tokio::test]
async fn an_older_message_does_not_answer_a_later_question() {
    let world = world().await;
    world.command("request", Some(("kind", "purchase"))).await;
    assert!(world.say(12, "1").await.contains("**2 of 12.**"));
    let late = world.say(11, "2").await;
    assert!(late.contains("later message"), "{late}");
    // The question is still the same one.
    assert!(world.say(13, "Pizza").await.contains("**3 of 12.**"));
}

#[tokio::test]
async fn quick_messages_never_answer_the_same_question_twice() {
    let world = world().await;
    world.command("request", Some(("kind", "purchase"))).await;
    let (first, second) = tokio::join!(world.say(11, "1"), world.say(12, "1"));
    let said = format!("{first}\n{second}");
    // Either the second one is the title, or the first one came too late.
    let one_was_late = said.contains("later message") && said.contains("**2 of 12.**");
    assert!(said.contains("**3 of 12.**") || one_was_late, "{said}");
}

#[tokio::test]
async fn an_open_request_goes_on_or_is_dropped() {
    let world = world().await;
    world.command("request", Some(("kind", "purchase"))).await;
    world.say(10, "1").await;
    let again = world.command("request", Some(("kind", "design"))).await;
    assert!(again.contains("isn't finished"), "{again}");
    assert!(dms(&world).last().unwrap().contains("**2 of 12.**"));
    assert_eq!(world.say(11, "cancel").await, "Dropped. Nothing was sent.");
    assert_eq!(world.say(12, "Pizza").await, "", "it is no longer listening");

    world.command("request", Some(("kind", "purchase"))).await;
    world.later(25 * 60).await;
    assert_eq!(world.say(13, "1").await, "", "a day later it is forgotten");
}

#[tokio::test]
async fn answers_survive_a_card_that_could_not_be_sent() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    let answer = world.say(31, "done").await;
    assert!(answer.contains("Your answers are still here."), "{answer}");
    assert!(world.say(32, "done").await.contains("Title: Pizza"));
}

#[tokio::test]
async fn an_edited_purchase_is_what_goes_out() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    world.say(31, "done").await;
    let unclear = world.edit(&[("unit", "a lot")]).await.unwrap_err();
    assert!(unclear.contains("couldn't read that amount"), "{unclear}");
    let card = world.edit(&[("title", "Better pizza"), ("unit", "$10")]).await.unwrap();
    for line in [
        "Title: Better pizza",
        "Shop: Synthetic Pizza",
        "Price: 3 × $10.00",
        "Tax and shipping: $4.00",
        "Total: $34.00",
        "Reason: Dinner",
        "File: receipt.pdf",
    ] {
        assert!(card.contains(line), "{line}: {card}");
    }
    assert!(world.approve().await.contains("is on its way"));
    let sent = world.test.dashboard.edit(|state| state.purchases.clone());
    let [(_, sent)] = sent.as_slice() else { panic!("one request, not {}", sent.len()) };
    assert_eq!((sent.title.expose(), sent.total_cents), ("Better pizza", 3400));
    assert_eq!((sent.status, sent.attachments), (PurchaseStatus::Submitted, 1));
}

#[tokio::test]
async fn an_edited_design_is_what_goes_out() {
    let world = world().await;
    world.command("request", Some(("kind", "design"))).await;
    let answers = ["1", "Poster", "Big letters", "A4", "skip", "skip", "2"];
    for (id, answer) in (10..).zip(answers) {
        world.say(id, answer).await;
    }
    let card = world.edit(&[("brief", "Small letters"), ("formats", " ")]).await.unwrap();
    assert!(card.contains("Title: Poster") && card.contains("Small letters"), "{card}");
    assert!(!card.contains("Formats") && !card.contains("Big letters"), "{card}");
    assert!(world.approve().await.contains("The designers have your request!"));
    assert_eq!(world.test.dashboard.edit(|state| state.designs.len()), 1);
}

#[tokio::test]
async fn a_purchase_by_the_club_needs_no_receipt() {
    let world = world().await;
    world.command("request", Some(("kind", "purchase"))).await;
    let link = "https://shop.example/pizza";
    let answers = [
        "2",
        "Pizza",
        "Synthetic Pizza",
        link,
        "1",
        "12.50",
        "0",
        "Food",
        "skip",
        "skip",
        "Dinner",
    ];
    for (id, answer) in (10..).zip(answers) {
        let said = world.say(id, answer).await;
        assert!(said.contains(" of 12.**"), "{answer}: {said}");
    }
    let card = world.say(31, "done").await;
    assert!(card.contains("Paid by: the club") && card.contains(link), "{card}");
    assert!(!card.contains("Event:") && !card.contains("Needed by:"), "{card}");
    assert!(world.approve().await.contains("is on its way"));
    assert_eq!(purchases(&world), [(PurchaseStatus::Submitted, 0)]);
}

#[tokio::test]
async fn what_is_gone_from_the_dashboard_is_noticed_before_the_card() {
    let world = world().await;
    fill_in_purchase(&world).await;
    let events = world.test.dashboard.edit(|state| std::mem::take(&mut state.events));
    let told = world.say(31, "done").await;
    assert!(told.contains("event isn't on the dashboard any more"), "{told}");
    world.test.dashboard.edit(|state| {
        state.events = events;
        state.options.as_mut().unwrap().funds.clear();
    });
    let told = world.say(32, "done").await;
    assert!(told.contains("can't be used any more"), "{told}");
    assert_eq!(purchases(&world), []);
}

#[tokio::test]
async fn a_receipt_that_cannot_be_read_stops_the_request() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    world.test.discord.edit(|state| state.fail_next_read = Some(ErrorKind::Unavailable));
    let told = world.say(31, "done").await;
    assert!(told.contains("couldn't read a receipt from Discord"), "{told}");
    assert!(world.say(32, "done").await.contains("Title: Pizza"));
    world.test.discord.edit(|state| state.files.clear());
    let answer = world.approve().await;
    assert!(answer.contains("nothing was sent"), "{answer}");
    assert_eq!(purchases(&world), []);
}

#[tokio::test]
async fn a_receipt_that_became_something_else_is_not_sent() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    world.say(31, "done").await;
    world.test.discord.edit(|state| {
        state.files.values_mut().for_each(|file| *file = b"MZ program".to_vec());
    });
    let answer = world.approve().await;
    assert!(answer.contains("nothing was sent"), "{answer}");
    assert_eq!(purchases(&world), []);
}

#[tokio::test]
async fn only_someone_the_dashboard_knows_can_start() {
    let world = world().await;
    world.test.dashboard.edit(|state| state.officers.clear());
    world.command("request", Some(("kind", "purchase"))).await;
    assert_eq!(world.sent().len(), 0);
}

/// The model sees the tool too. It could name any message.
#[tokio::test]
async fn nobody_can_send_someone_elses_file() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    let caller = Caller {
        user: OFFICER,
        level: AccessLevel::Officer,
        channel: DM,
        thread: None,
        parent: None,
        guild: None,
    };
    let arguments = json!({
        "request": {
            "type": "reimbursement", "title": "Pizza", "vendor": "Shop", "quantity": 1,
            "unitCostCents": 100, "taxShipCents": 0, "expenseAccountId": "id-Food",
            "fundId": "id-Operating", "justification": "Dinner", "submit": true
        },
        "receipts": [{
            "channel": DM.to_string(), "message": (LATER + 30).to_string(),
            "name": "receipt.pdf", "bytes": PDF.len()
        }]
    });
    let ask = async || {
        let (app, arguments) = (&world.test.app, arguments.clone());
        app.ask_approval("submit_purchase_request", caller, arguments, vec![]).await
    };
    ask().await.unwrap();
    world.test.discord.edit(|state| {
        for message in &mut state.posted {
            message.author = TestApp::STRANGER;
        }
    });
    let refused = ask().await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn the_model_can_only_start_the_questions() {
    let world = world().await;
    let caller = TestApp::caller(AccessLevel::Officer);
    let start = |arguments| world.test.app.read_with_tool("start_request", caller, arguments);
    assert!(start(json!({"kind": "purchase", "title": "Pizza"})).await.is_err());
    let answer = start(json!({"kind": "purchase"})).await.unwrap();
    assert!(answer.for_model.is_none());
    assert!(dms(&world)[0].contains("Who pays?"));
}

#[tokio::test]
async fn the_model_is_not_offered_what_only_the_form_may_send() {
    let world = world().await;
    let offered = world.test.app.registry.tool_definitions(AccessLevel::Officer);
    let names: Vec<_> = offered.iter().map(|tool| tool.name).collect();
    assert!(names.contains(&"start_request"), "{names:?}");
    assert!(!names.iter().any(|name| name.starts_with("submit_")), "{names:?}");
}

/// Sends the request without a receipt, and returns its ID.
async fn sent_purchase(world: &World) -> String {
    fill_in_purchase(world).await;
    world.say(31, "done").await;
    world.approve().await;
    world.later(6).await;
    world.test.dashboard.edit(|state| state.purchases[0].1.id.clone())
}

#[tokio::test]
async fn a_status_that_comes_back_is_not_told_again() {
    let world = world().await;
    let id = sent_purchase(&world).await;
    let before = dms(&world).len();
    // Buying it failed twice.
    for _ in 0..3 {
        for status in [PurchaseStatus::Approved, PurchaseStatus::Fulfilling] {
            world.test.dashboard.edit(|state| state.purchases[0].1.status = status);
            world.changed(ChangeKind::PurchaseRequest, &id).await;
        }
    }
    let news = dms(&world).split_off(before);
    assert_eq!(news.len(), 2, "{news:?}");
    assert!(news[0].contains("was approved!") && news[1].contains("is being bought."));
}

#[tokio::test]
async fn one_persons_failed_news_does_not_stop_the_others() {
    const KIM: UserId = UserId::new(5);
    const CURSOR: &str = "changes_cursor";
    for (failure, cursor, again) in
        [(ErrorKind::NotFound, "cursor-1", 0), (ErrorKind::RateLimited, "old", 1)]
    {
        let world = world().await;
        let id = sent_purchase(&world).await;
        world.test.dashboard.edit(|state| {
            state.officers.push(FakeDashboard::officer("u5", KIM));
            state.purchases[0].1.status = PurchaseStatus::Approved;
            let mut theirs = state.purchases[0].1.clone();
            theirs.id = "kims".into();
            state.purchases.push((KIM, theirs));
        });
        let (notices, now) = (world.test.app.services.store.notices(), world.test.clock.now());
        notices.claim("purchase_request", "kims", "submitted", Some(KIM), now).await.unwrap();
        notices.claim(CURSOR, CURSOR, "old", None, now).await.unwrap();
        let before = dms(&world).len();
        world.test.discord.edit(|state| state.fail_next_send = Some(failure));
        let theirs =
            Changed { kind: ChangeKind::PurchaseRequest, id: "kims".into(), officer_id: None };
        world.test.dashboard.edit(|state| state.changes.push(theirs));
        world.changed(ChangeKind::PurchaseRequest, &id).await;
        assert_eq!(dms(&world).len(), before);
        assert_eq!(world.sent_to(Destination::Person(KIM)).len(), 1, "{failure:?}");
        assert_eq!(notices.get(CURSOR, CURSOR).await.unwrap().unwrap().value, cursor);
        world.changed(ChangeKind::PurchaseRequest, &id).await;
        assert_eq!(dms(&world).len(), before + again, "{failure:?}");
        assert_eq!(world.sent_to(Destination::Person(KIM)).len(), 1);
    }
}

#[tokio::test]
async fn a_request_is_followed_even_if_dobby_stops_while_sending_it() {
    let world = world().await;
    fill_in_purchase(&world).await;
    world.send_file(30, "receipt.pdf", PDF).await;
    world.say(31, "done").await;
    world.later(6).await;
    world.test.dashboard.edit(|state| state.receipts_hang = true);
    let noted = async {
        let notices = world.test.app.services.store.notices();
        while notices.all("purchase_request").await.unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    };
    let stopped = async {
        tokio::select! {
            answer = world.approve() => panic!("{answer}"),
            () = noted => {}
        }
    };
    let noted = tokio::time::timeout(Duration::from_secs(20), stopped).await;
    assert!(noted.is_ok(), "it is never noted");

    // They finish it on the dashboard, as they are told.
    let before = dms(&world).len();
    let id = world.test.dashboard.edit(|state| {
        state.purchases[0].1.status = PurchaseStatus::Approved;
        state.purchases[0].1.id.clone()
    });
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    let news = dms(&world).split_off(before);
    assert!(news.iter().any(|news| news.contains("was approved!")), "{news:?}");
}

#[tokio::test]
async fn a_request_that_may_have_arrived_is_said_not_to_be_followed() {
    for (kind, title) in [("purchase", "Pizza"), ("design", "Poster")] {
        for (failure, is_told) in [(ErrorKind::Timeout, true), (ErrorKind::InvalidInput, false)] {
            let world = world().await;
            if kind == "purchase" {
                fill_in_purchase(&world).await;
                world.say(31, "done").await;
            } else {
                world.command("request", Some(("kind", kind))).await;
                let answers = ["1", "Poster", "Big letters", "skip", "skip", "skip", "2"];
                for (id, answer) in (10..).zip(answers) {
                    world.say(id, answer).await;
                }
            }
            world.test.dashboard.fail_next(failure);
            world.approve().await;
            let told = format!("whether your request **{title}** arrived");
            assert_eq!(dms(&world).iter().any(|dm| dm.contains(&told)), is_told, "{failure:?}");
        }
    }
}

#[tokio::test]
async fn a_file_that_came_too_late_is_said_not_to_be_in_it() {
    let world = world().await;
    fill_in_purchase(&world).await;
    let hold = Arc::new(Barrier::new(2));
    world.test.discord.edit(|state| state.hold_next_download = Some(Arc::clone(&hold)));
    // They write "done" while Dobby still looks at the file.
    let done = async {
        hold.wait().await;
        let card = world.say(31, "done").await;
        hold.wait().await;
        card
    };
    let (told, card) = tokio::join!(world.send_file(30, "receipt.pdf", PDF), done);
    assert!(card.contains("Title: Pizza") && !card.contains("File:"), "{card}");
    assert!(told.contains("this file isn't in it"), "{told}");
}

#[tokio::test]
async fn the_command_in_a_channel_leaves_nothing_there() {
    let world = world().await;
    let told = world.command("request", Some(("kind", "purchase"))).await;
    assert_eq!(told, "I sent you a DM. Answer the questions there.");
    assert_eq!(world.sent_to(Destination::Channel(TestApp::CHANNEL)).len(), 0);
    assert!(world.test.discord.edit(|state| state.threads.is_empty()));
}

/// Dobby starts a thread for each question to the model, before it knows what the question is about.
#[tokio::test]
async fn a_mention_gets_only_the_pointer_to_the_dm() {
    let world = world().await;
    let features: Vec<_> = all_features().into_iter().chain(agent::features()).collect();
    let redactor = Arc::new(PatternRedactor::new().unwrap());
    let services = Services { redactor, ..world.test.app.services.clone() };
    let app = Arc::new(App::new(services, Registry::new(&features).unwrap()));
    let says = |text: &str| ModelReply { text: FromModel::received(text), ..ModelReply::default() };
    let call = ModelToolCall {
        id: "call-1".into(),
        name: "start_request".into(),
        arguments: FromModel::received(r#"{"kind": "purchase"}"#),
    };
    world.test.model.edit(|state| {
        state.replies.push_back(says(r#"{"lane": "read", "tools": ["start_request"]}"#));
        state.replies.push_back(ModelReply { tool_calls: vec![call], ..ModelReply::default() });
    });
    let hear = async |message: PostedMessage| {
        world.test.discord.edit(|state| state.posted.push(message.clone()));
        if let Some(work) = app.receive(DiscordEvent::Posted(message)).await {
            work.await.unwrap();
        }
    };
    let mention = TestApp::posted(1, "<@999> I need to buy pizza");
    hear(PostedMessage { mentions_dobby: true, ..mention }).await;
    let thread = ChannelId::new(1);
    let pointer = "Let's do that in our DM. The first question is there.";
    assert_eq!(world.sent_to(Destination::Channel(thread)), [pointer]);
    assert_eq!(world.sent_to(Destination::Channel(TestApp::CHANNEL)).len(), 0);
    assert!(dms(&world)[0].contains("**1 of 12.**"));

    // What is written in the thread answers no question.
    let answer = TestApp::posted(2, "1");
    let at = MessageRef { channel: thread, ..answer.at };
    hear(PostedMessage { at, parent: Some(TestApp::CHANNEL), ..answer }).await;
    assert_eq!(world.sent().len(), 2);
    assert!(world.say(10, "1").await.contains("**2 of 12.**"));
}
