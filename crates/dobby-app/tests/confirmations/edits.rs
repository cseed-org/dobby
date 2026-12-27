//! When the new card of an edit can't be sent, or someone approves the old one meanwhile.

use super::*;

impl Test {
    async fn state(&self, id: i64) -> ActionState {
        let actions = self.test.app.services.store.actions();
        actions.get(ActionId::new(id)).await.unwrap().unwrap().state
    }

    /// An approvals channel that is right for the asker, but where Dobby may not write any more.
    async fn choose_unwritable(&self) {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        self.test.discord.edit(|state| state.access.insert((ASKER, APPROVALS), access));
        self.test.app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap();
        self.test.discord.edit(|state| state.unwritable.insert(APPROVALS));
    }

    /// Edits request 1, and does `meanwhile` when all of the new content is there but no button.
    async fn edit_and(&self, old: &SentMessage, meanwhile: impl Future<Output = ()>) -> Outcome {
        let hold = Arc::new(Barrier::new(2));
        let hold_next = || {
            let hold = Some(Arc::clone(&hold));
            self.test.discord.edit(|state| state.hold_next_send = hold);
        };
        hold_next();
        let (outcome, ()) = tokio::join!(self.edit(old, "hello"), async {
            hold.wait().await;
            hold_next();
            hold.wait().await;
            // The second message is the text itself.
            hold.wait().await;
            assert!(self.sent().last().unwrap().message.text().contains("hello"));
            assert_eq!(self.card().at, old.at, "no new button yet");
            meanwhile.await;
            hold.wait().await;
        });
        outcome
    }
}

#[tokio::test]
async fn an_edit_that_cannot_be_sent_leaves_the_old_card_and_its_approval() {
    for is_refused in [true, false] {
        let test = Test::new().await;
        test.ask("post", "helo").await;
        let old = test.card();
        let shown = test.press(ASKER, &old, "Approve").await.card();
        if is_refused {
            test.choose_unwritable().await;
        } else {
            test.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
        }
        let told = test.edit(&old, "hello").await.private();
        assert_eq!(told.contains("can't write in the approvals channel"), is_refused, "{told}");
        assert_eq!(test.text(&old), shown, "the old card is as it was");
        assert_eq!(test.state(2).await, ActionState::Cancelled);
        assert_eq!(test.press(SECOND, &old, "Approve").await.card(), "**Request 1**\nPosted.");
        assert_eq!(*test.posts.0.lock().unwrap(), ["helo"]);
    }
}

#[tokio::test]
async fn a_new_request_says_when_dobby_cannot_write_in_the_approvals_channel() {
    let test = Test::new().await;
    test.choose_unwritable().await;
    let arguments = json!({"text": "hello"});
    let asked = test.test.app.ask_approval("post", Test::in_server(), arguments, vec![]).await;
    let told = asked.unwrap_err();
    assert_eq!(told.user_text(), "Dobby can't write in the approvals channel. Ask an admin.");
    assert!(test.sent().is_empty());
    assert_eq!(test.state(1).await, ActionState::Cancelled);
    // It can't be chosen either.
    let again = test.test.app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap_err();
    assert!(again.user_text().contains("can't use that channel"), "{}", again.user_text());
}

#[tokio::test]
async fn an_edit_whose_buttons_cannot_be_sent_leaves_no_card_that_works() {
    let test = Test::new().await;
    test.ask("post", "helo").await;
    let old = test.card();
    let told = test.edit_and(&old, async {
        assert_eq!(test.state(1).await, ActionState::Pending, "the old card still works");
        test.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    });
    let told = told.await.card();
    assert!(told.contains("This card is closed: ask again."), "{told}");
    for id in [1, 2] {
        assert_eq!(test.state(id).await, ActionState::Cancelled);
    }
    assert!(test.press(ASKER, &old, "Approve").await.private().contains("already handled"));
    assert!(test.posts.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_approval_during_an_edit_counts_and_the_new_card_gets_no_buttons() {
    let test = Test::new().await;
    test.ask("post", "helo").await;
    let old = test.card();
    test.press(ASKER, &old, "Approve").await.card();
    let told = test.edit_and(&old, async {
        assert_eq!(test.press(SECOND, &old, "Approve").await.card(), "**Request 1**\nPosted.");
    });
    assert!(told.await.private().contains("already handled"));
    assert_eq!(*test.posts.0.lock().unwrap(), ["helo"], "what was approved, once");
    let last = test.sent().pop().unwrap().message;
    assert!(last.text().contains("**Request 2**") && last.text().contains("closed"));
    assert!(last.buttons().is_empty());
    assert_eq!(test.state(2).await, ActionState::Cancelled);
}
