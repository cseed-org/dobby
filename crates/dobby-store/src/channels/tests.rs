use crate::testing::{at, store};
use dobby_core::ids::{ChannelId, UserId};

const ADMIN: UserId = UserId::new(1);

#[tokio::test]
async fn an_admin_turns_channels_on_and_off_and_each_change_is_recorded_once() {
    let (store, _folder) = store();
    let (first, second) = (ChannelId::new(7), ChannelId::new(u64::MAX));
    assert!(store.channels().remembered().await.unwrap().is_empty(), "none by default");
    store.channels().remember([first, second].into(), ADMIN, at(1)).await.unwrap();
    store.channels().remember([first].into(), ADMIN, at(2)).await.unwrap();
    assert_eq!(store.channels().remembered().await.unwrap(), [first, second].into());

    store.channels().forget([first].into(), ADMIN, at(3)).await.unwrap();
    store.channels().forget([first].into(), ADMIN, at(4)).await.unwrap();
    assert_eq!(store.channels().remembered().await.unwrap(), [second].into());
    let log = store.audit().latest(10).await.unwrap();
    let log: Vec<_> = log.iter().map(|entry| (&*entry.action, &*entry.subject)).collect();
    let second = format!("channel:{second}");
    assert_eq!(
        log,
        [("memory.off", "channel:7"), ("memory.on", &*second), ("memory.on", "channel:7")]
    );
}

#[tokio::test]
async fn forgetting_a_channel_leaves_none_of_its_words_and_keeps_the_others() {
    let (store, folder) = store();
    let (gone, kept) = (ChannelId::new(7), ChannelId::new(8));
    store.channels().remember([gone, kept].into(), ADMIN, at(1)).await.unwrap();
    store
        .write("filling the test database", |db| {
            // The second message, topic and decision are from a thread in the channel.
            db.execute_batch(
                "INSERT INTO messages (id, channel_id, parent_id, author_id, author_name, content,
                     content_hash, sent_at, expires_at)
                 VALUES (1, 7, NULL, 3, 'Sam', 'zanzibar one', x'00', 0, 1),
                        (2, 70, 7, 3, 'Sam', 'zanzibar two', x'00', 0, 1),
                        (3, 8, NULL, 3, 'Sam', 'marigold', x'00', 0, 1);
                 INSERT INTO topics (id, channel_id, parent_id, title, summary, first_message_at,
                     last_message_at, created_at)
                 VALUES (1, 7, NULL, 'zanzibar', 'zanzibar', 0, 1, 2),
                        (2, 70, 7, 'zanzibar', 'zanzibar', 0, 1, 2),
                        (3, 8, NULL, 'marigold', 'marigold', 0, 1, 2);
                 INSERT INTO claims VALUES (1, 1, 'zanzibar');
                 INSERT INTO claim_sources VALUES (1, 1, x'00');
                 INSERT INTO decisions (id, channel_id, parent_id, subject, value, status, decided_at)
                 VALUES (1, 7, NULL, 'zanzibar', 'yes', 'decided', 0),
                        (2, 70, 7, 'zanzibar', 'yes', 'decided', 0),
                        (3, 8, NULL, 'marigold', 'yes', 'decided', 0);",
            )
        })
        .await
        .unwrap();

    store.channels().forget([gone].into(), ADMIN, at(2)).await.unwrap();
    let count = |table: &'static str| {
        store.read("counting", move |db| {
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0))
        })
    };
    for table in ["messages", "topics", "decisions"] {
        assert_eq!(count(table).await.unwrap(), 1, "{table}");
    }
    assert_eq!(count("claims").await.unwrap(), 0);
    for entry in std::fs::read_dir(folder.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(!bytes.windows(8).any(|part| part == b"zanzibar"));
    }
}
