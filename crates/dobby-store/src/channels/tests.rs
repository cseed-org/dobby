use crate::{
    Store,
    testing::{at, store},
};
use dobby_core::ids::{ChannelId, UserId};

const ADMIN: UserId = UserId::new(1);

#[tokio::test]
async fn an_admin_turns_channels_on_and_off_and_each_change_is_recorded_once() {
    let (store, _folder) = store();
    let (first, second) = (ChannelId::new(7), ChannelId::new(u64::MAX));
    assert!(store.channels().remembered().await.unwrap().is_empty(), "none by default");
    store.channels().remember([first, second].into(), ADMIN, at(1)).await.unwrap();
    store.channels().remember([first].into(), ADMIN, at(2)).await.unwrap();
    let since_the_first_time = [(first, at(1)), (second, at(1))].into();
    assert_eq!(store.channels().remembered().await.unwrap(), since_the_first_time);

    store.channels().forget([first].into(), Some(ADMIN), at(3)).await.unwrap();
    store.channels().forget([first].into(), Some(ADMIN), at(4)).await.unwrap();
    assert_eq!(store.channels().remembered().await.unwrap(), [(second, at(1))].into());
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

    store.channels().forget([gone].into(), Some(ADMIN), at(2)).await.unwrap();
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

async fn count(store: &Store, sql: &'static str) -> i64 {
    store.read("counting", move |db| db.query_row(sql, [], |row| row.get(0))).await.unwrap()
}

#[tokio::test]
async fn tasks_stay_without_their_sources_and_an_older_decision_stays_replaced() {
    let (store, _folder) = store();
    store
        .write("filling the test database", |db| {
            // Channel 7 replaced channel 8's decision. The first task is from channel 7, the second
            // names a message from its thread, and the third has nothing to do with it.
            db.execute_batch(
                "INSERT INTO messages (id, channel_id, parent_id, author_id, author_name, content,
                     content_hash, sent_at, expires_at)
                 VALUES (2, 70, 7, 3, 'Sam', 'moved', x'00', 0, 1);
                 INSERT INTO decisions (id, channel_id, subject, value, status, decided_at)
                 VALUES (2, 7, 'mixer', 'May 9', 'decided', 1),
                        (3, 8, 'picnic', 'May 4', 'decided', 1);
                 INSERT INTO decisions (id, channel_id, subject, value, status, decided_at,
                     superseded_by)
                 VALUES (1, 8, 'mixer', 'May 2', 'decided', 0, 2);
                 INSERT INTO tasks (id, title, created_by, owner_id, state, channel_id, created_at,
                     updated_at)
                 VALUES (1, 'a', 1, 1, 'accepted', 7, 0, 0), (2, 'b', 1, 1, 'accepted', NULL, 0, 0),
                        (3, 'c', 1, 1, 'accepted', 8, 0, 0);
                 INSERT INTO task_sources VALUES (1, 1, x'00'), (2, 2, x'00'), (3, 3, x'00');",
            )
        })
        .await
        .unwrap();
    // It was never turned on, and what is there still goes.
    store.channels().forget([ChannelId::new(7)].into(), Some(ADMIN), at(9)).await.unwrap();
    assert_eq!(count(&store, "SELECT count(*) FROM tasks").await, 3);
    assert_eq!(count(&store, "SELECT sum(task_id) FROM task_sources").await, 3);
    assert_eq!(count(&store, "SELECT sum(id) FROM decisions").await, 1 + 3);
    assert_eq!(count(&store, "SELECT sum(id) FROM readable_decisions").await, 3);
    assert!(store.audit().latest(10).await.unwrap().is_empty(), "nothing was turned off");
}

#[tokio::test]
async fn what_nobody_accepted_goes_also_from_a_thread_whose_messages_are_gone() {
    let (store, _folder) = store();
    store
        .write("filling the test database", |db| {
            // Channel 70 is a thread in 7. Its messages are not kept any more. The last two tasks were
            // typed in channel 7, and come from another channel.
            db.execute_batch(
                "INSERT INTO tasks (id, title, created_by, owner_id, state, channel_id, parent_id,
                     created_at, updated_at)
                 VALUES (1, 'a', 1, 2, 'offered', 70, 7, 0, 0), (2, 'b', 1, 2, 'accepted', 70, 7, 0, 0),
                        (4, 'c', 1, 2, 'declined', 7, NULL, 0, 0), (8, 'd', 1, 2, 'offered', 7, NULL, 0, 0),
                        (16, 'e', 1, 2, 'offered', 8, NULL, 0, 0);
                 INSERT INTO task_sources VALUES (1, 1, x'00'), (2, 1, x'00'), (4, 2, x'00'),
                        (16, 3, x'00');",
            )
        })
        .await
        .unwrap();
    store.channels().forget([ChannelId::new(7)].into(), Some(ADMIN), at(9)).await.unwrap();
    assert_eq!(count(&store, "SELECT sum(id) FROM tasks").await, 2 + 8 + 16);
    assert_eq!(count(&store, "SELECT sum(task_id) FROM task_sources").await, 16);
    let with_a_place = "SELECT sum(id) FROM tasks WHERE channel_id IS NOT NULL";
    assert_eq!(count(&store, with_a_place).await, 8 + 16, "the accepted one is in no digest now");
}
