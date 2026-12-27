use super::*;
use crate::testing::{at, store};

async fn readable(store: &Store) -> [i64; 3] {
    store
        .read("counting", |db| {
            let count = |view: &str| {
                db.query_row(&format!("SELECT count(*) FROM {view}"), [], |row| row.get(0))
            };
            Ok([
                count("readable_messages")?,
                count("readable_topics")?,
                count("readable_decisions")?,
            ])
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_change_hides_all_that_came_from_the_message_until_it_is_done() {
    let (store, _folder) = store();
    store
        .write("filling the test database", |db| {
            db.execute_batch(
                "INSERT INTO messages (id, channel_id, parent_id, author_id, author_name,
                     content, content_hash, sent_at, expires_at)
                 VALUES (1, 2, 20, 3, 'Sam', 'a', x'00', 0, 1),
                     (5, 6, NULL, 3, 'Sam', 'b', x'00', 0, 1);
                 INSERT INTO topics (id, channel_id, parent_id, title, summary, first_message_at,
                     last_message_at, created_at) VALUES (1, 2, 20, 'a', 'a', 0, 1, 2);
                 INSERT INTO claims VALUES (1, 1, 'a');
                 INSERT INTO claim_sources VALUES (1, 1, x'00');
                 INSERT INTO decisions (id, channel_id, parent_id, subject, value, status, decided_at)
                 VALUES (1, 2, 20, 'a', 'a', 'decided', 1);
                 INSERT INTO decision_sources VALUES (1, 1, x'00');",
            )
        })
        .await
        .unwrap();
    assert_eq!(readable(&store).await, [2, 1, 1]);
    let place = MessageRef { channel: ChannelId::new(2), message: MessageId::new(1) };
    for change in [
        MessageChange::Edited(place),
        MessageChange::Deleted(place),
        MessageChange::ChannelDeleted(ChannelId::new(2)),
    ] {
        let pending = store.changes().begin(vec![change], at(0)).await.unwrap();
        assert_eq!(readable(&store).await, [1, 0, 0], "{change:?}");
        store.changes().done(&pending).await.unwrap();
        assert_eq!(readable(&store).await, [2, 1, 1]);
    }
    // The channel of a thread.
    let parent = MessageChange::ChannelDeleted(ChannelId::new(20));
    store.changes().begin(vec![parent], at(0)).await.unwrap();
    assert_eq!(readable(&store).await, [1, 0, 0]);
}

#[tokio::test]
async fn an_unfinished_change_comes_back_later_and_later() {
    let (store, _folder) = store();
    let place = MessageRef { channel: ChannelId::new(2), message: MessageId::new(u64::MAX) };
    let change = MessageChange::Deleted(place);
    let begun = store.changes().begin(vec![change], at(0)).await.unwrap();
    let retry = async |seconds| store.changes().retry(at(seconds)).await.unwrap();
    assert_eq!(retry(59).await, None);
    assert_eq!(retry(60).await, Some(begun[0]));
    assert_eq!(retry(119).await, None);
    assert_eq!(retry(120).await, Some(begun[0]));
    assert_eq!(retry(359).await, None);
    assert_eq!(retry(360).await, Some(begun[0]));
    store.changes().done(&begun).await.unwrap();
    assert_eq!(retry(1_000_000).await, None);
}
