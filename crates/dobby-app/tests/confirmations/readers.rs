//! Without an approvals channel, a card for two goes only where nobody but officers reads.

use super::*;

const REFUSAL: &str = "People who aren't officers can read this. Ask in a channel for officers only, \
                       or have an admin choose one on Dobby's page.";
const THREAD: ChannelId = ChannelId::new(72);

impl Test {
    fn let_in(&self, person: UserId, channel: ChannelId) {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        self.test.discord.edit(|state| state.access.insert((person, channel), access));
    }

    async fn ask_in(&self, caller: Caller) -> Result<Message> {
        self.test.app.ask_approval("post", caller, json!({"text": "hello"}), vec![]).await
    }

    /// Nothing is posted, and nothing is stored under the next number.
    async fn is_refused_in(&self, caller: Caller, next: i64) {
        let sent = self.sent().len();
        let refused = self.ask_in(caller).await.unwrap_err();
        assert_eq!((refused.kind(), refused.user_text()), (ErrorKind::NotAllowed, REFUSAL));
        assert_eq!(self.sent().len(), sent);
        let actions = self.test.app.services.store.actions();
        assert!(actions.get(ActionId::new(next)).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn a_card_for_two_is_refused_where_others_read() {
    let test = Test::new().await;
    // Nobody is known to read this one, which is no proof.
    test.is_refused_in(Caller { channel: APPROVALS, ..Test::in_server() }, 1).await;
    test.let_in(TestApp::STRANGER, TestApp::CHANNEL);
    test.is_refused_in(Test::in_server(), 1).await;
    // In the thread that Dobby began on a question there, the same people read along.
    test.is_refused_in(Caller { thread: Some(THREAD), ..Test::in_server() }, 1).await;
    // What only the asker confirms goes to their DMs, wherever they ask.
    test.ask("note", "hello").await;
    assert_eq!(test.card().to, Destination::Person(ASKER));
}

#[tokio::test]
async fn a_threads_own_readers_count_too() {
    let test = Test::new().await;
    let in_thread = Caller { channel: THREAD, parent: Some(TestApp::CHANNEL), ..Test::in_server() };
    test.test.discord.edit(|state| state.threads.insert(THREAD, (TestApp::CHANNEL, None)));
    test.ask_in(in_thread).await.unwrap();
    assert_eq!(test.card().to, Destination::Channel(THREAD), "a public one, like its channel");
    // From now on it is private: its members are known.
    test.let_in(ASKER, THREAD);
    test.ask_in(in_thread).await.unwrap();
    test.let_in(TestApp::STRANGER, THREAD);
    test.is_refused_in(in_thread, 3).await;
}

#[tokio::test]
async fn an_edit_is_refused_once_others_read_and_the_old_card_stays() {
    let test = Test::new().await;
    test.ask("post", "helo").await;
    let old = test.card();
    let (shown, sent) = (test.text(&old), test.sent().len());
    test.let_in(TestApp::STRANGER, TestApp::CHANNEL);
    assert_eq!(test.edit(&old, "hello").await.private(), REFUSAL);
    assert_eq!((test.text(&old), test.sent().len()), (shown, sent));
    let actions = test.test.app.services.store.actions();
    assert!(actions.get(ActionId::new(2)).await.unwrap().is_none(), "nothing is stored");
    test.press(ASKER, &old, "Approve").await.card();
    assert_eq!(test.press(SECOND, &old, "Approve").await.card(), "**Request 1**\nPosted.");
}
