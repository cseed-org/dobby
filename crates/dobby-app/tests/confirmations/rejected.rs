//! Any officer can stop what needs a second officer.

use super::*;

#[tokio::test]
async fn an_officer_rejects_a_card_for_two_and_the_asker_hears_from_whom() {
    let test = Test::new().await;
    for confirmed in [false, true] {
        let before = test.dms(ASKER).len();
        test.ask("post", "hello").await;
        let card = test.card();
        if confirmed {
            test.press(ASKER, &card, "Approve").await.card();
        }
        let guest = test.press(TestApp::STRANGER, &card, "Reject").await.private();
        assert!(guest.contains("or an officer"), "{guest}");
        let shown = test.press(SECOND, &card, "Reject").await.card();
        assert!(shown.contains(&format!("<@{SECOND}> rejected this")), "{shown}");
        let told = test.dms(ASKER).split_off(before);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains(&format!("<@{SECOND}> rejected this")), "{told:?}");
        assert!(!told[0].contains("hello"), "{told:?}");
        for person in [ASKER, SECOND] {
            let late = test.press(person, &card, "Approve").await.private();
            assert!(late.contains("already handled"), "{late}");
        }
    }
    let sent = test.sent().len();
    test.later(5).await;
    assert_eq!(test.sent().len(), sent, "nobody tells them again");
    assert!(test.posts.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_card_rejected_while_the_asker_confirms_does_not_look_open_again() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    let hold = Arc::new(Barrier::new(2));
    test.test.discord.edit(|state| state.hold_next_edit = Some(Arc::clone(&hold)));
    let rejects = async {
        // The asker's approval is stored, and the card doesn't show it yet.
        hold.wait().await;
        test.press(SECOND, &card, "Reject").await.card();
        hold.wait().await;
    };
    let (confirmed, ()) = tokio::join!(test.press(ASKER, &card, "Approve"), rejects);
    let shown = confirmed.card();
    assert!(shown.contains(&format!("<@{SECOND}> rejected this")), "{shown}");
    let last = test.sent().into_iter().find(|sent| sent.at == card.at).unwrap();
    assert!(last.message.text().contains("rejected this") && last.message.buttons().is_empty());
}

#[tokio::test]
async fn nothing_can_be_rejected_after_it_was_carried_out() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    test.press(ASKER, &card, "Approve").await.card();
    test.press(SECOND, &card, "Approve").await.card();
    let late = test.press(SECOND, &card, "Reject").await.private();
    assert!(late.contains("already handled"), "{late}");
    assert_eq!(test.text(&card), "**Request 1**\nPosted.");
}

#[tokio::test]
async fn what_one_person_confirms_is_theirs_alone_to_skip() {
    let test = Test::new().await;
    test.ask("note", "hello").await;
    let card = test.card();
    let refused = test.press(SECOND, &card, "Skip").await.private();
    assert!(refused.contains("Only the person"), "{refused}");
    test.press(ASKER, &card, "Approve").await.card();
    assert_eq!(*test.posts.0.lock().unwrap(), ["hello"]);
}

#[tokio::test]
async fn the_asker_hears_who_rejected_it_also_after_discord_was_away() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    test.test.discord.fail_next(ErrorKind::Unavailable);
    test.press(SECOND, &card, "Reject").await.card();
    assert!(test.dms(ASKER).is_empty());
    test.later(2).await;
    test.later(2).await;
    let told = test.dms(ASKER);
    assert!(told.len() == 1 && told[0].contains(&format!("<@{SECOND}> rejected this")), "{told:?}");
    assert!(test.text(&card).contains("rejected this"));
}
