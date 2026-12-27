//! A tool that needs a second officer only for some of what it is asked.

use super::*;

const SENT: &str = "sent you a DM";

fn see(test: &Test, person: UserId, channel: ChannelId) {
    let place = Place::Channel;
    let access = ChannelAccess { view_channel: true, read_message_history: true, place };
    test.test.discord.edit(|state| state.access.insert((person, channel), access));
}

async fn choose_approvals(test: &Test) {
    see(test, ASKER, APPROVALS);
    test.test.app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap();
}

#[tokio::test]
async fn where_the_card_goes_and_who_approves_depends_on_what_was_asked() {
    let test = Test::new().await;
    choose_approvals(&test).await;
    test.ask("sometimes", "inside").await;
    let card = test.card();
    assert_eq!(card.to, Destination::Person(ASKER));
    assert!(test.press(ASKER, &card, "Approve").await.card().contains("Posted."));

    let answer = test.ask("sometimes", "outside").await.text();
    assert!(answer.contains(&format!("<#{APPROVALS}>")), "{answer}");
    let card = test.card();
    assert_eq!(card.to, Destination::Channel(APPROVALS));
    assert!(test.press(ASKER, &card, "Approve").await.card().contains("second officer has to"));
    assert!(test.press(ASKER, &card, "Approve").await.private().contains("Someone else"));
    assert_eq!(*test.posts.0.lock().unwrap(), ["inside"]);
    assert!(test.press(SECOND, &card, "Approve").await.card().contains("Posted."));
    assert_eq!(*test.posts.0.lock().unwrap(), ["inside", "outside"]);
}

#[tokio::test]
async fn others_in_the_channel_do_not_learn_which_it_was() {
    let test = Test::new().await;
    choose_approvals(&test).await;
    see(&test, TestApp::STRANGER, TestApp::CHANNEL);
    let alone = test.ask("sometimes", "inside").await.text();
    let two = test.ask("sometimes", "outside").await.text();
    assert!(alone.contains(SENT));
    assert_eq!(alone, two);
    assert_eq!(test.card().to, Destination::Channel(APPROVALS));
    let told = test.dms(ASKER).pop().unwrap();
    assert!(told.contains(&format!("<#{APPROVALS}>")), "{told}");
}

#[tokio::test]
async fn a_card_that_its_asker_cannot_be_told_of_is_closed() {
    let test = Test::new().await;
    choose_approvals(&test).await;
    see(&test, TestApp::STRANGER, TestApp::CHANNEL);
    test.test.discord.edit(|state| state.closed_dms.insert(ASKER));
    let ask = test.test.app.ask_approval(
        "sometimes",
        Test::in_server(),
        json!({"text": "outside"}),
        vec![],
    );
    assert_eq!(ask.await.unwrap_err().kind(), ErrorKind::Unreachable);
    let action = test.test.app.services.store.actions().get(ActionId::new(1)).await.unwrap();
    assert_eq!(action.unwrap().state, ActionState::Cancelled);
    let buttons = test.sent().iter().filter(|sent| !sent.message.buttons().is_empty()).count();
    assert_eq!(buttons, 0);
}

#[tokio::test]
async fn without_a_place_for_two_nothing_is_stored() {
    let test = Test::new().await;
    see(&test, TestApp::STRANGER, TestApp::CHANNEL);
    let ask = |text| {
        let arguments = json!({"text": text});
        test.test.app.ask_approval("sometimes", Test::in_server(), arguments, vec![])
    };
    let refused = ask("outside").await.unwrap_err();
    assert!(refused.user_text().contains("officers only"), "{}", refused.user_text());
    assert!(test.sent().is_empty());
    let actions = test.test.app.services.store.actions();
    assert!(actions.get(ActionId::new(1)).await.unwrap().is_none());
    assert!(ask("inside").await.unwrap().text().contains(SENT));
}

#[tokio::test]
async fn a_card_edited_into_the_other_kind_gets_the_other_rule() {
    let test = Test::new().await;
    choose_approvals(&test).await;
    test.ask("sometimes", "inside").await;
    let old = test.card();
    test.edit(&old, "outside").await;
    let card = test.card();
    assert_eq!(card.to, Destination::Channel(APPROVALS));
    assert!(test.press(ASKER, &card, "Approve").await.card().contains("second officer has to"));
    assert!(test.posts.0.lock().unwrap().is_empty());
}
