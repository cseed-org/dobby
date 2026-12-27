use super::*;
use crate::{
    MessageChange, Setting,
    testing::{at, store},
};
use dobby_core::{ids::UserId, ports::discord::MessageRef};

const CHANNEL: ChannelId = ChannelId::new(2);
const THREAD: ChannelId = ChannelId::new(21);
const OTHER: ChannelId = ChannelId::new(3);
const ADMIN: UserId = UserId::new(1);

fn message(id: u64, content: &str) -> PostedMessage {
    PostedMessage {
        at: MessageRef { channel: CHANNEL, message: MessageId::new(id) },
        guild: None,
        parent: None,
        author: UserId::new(4),
        author_name: "Sam".into(),
        author_roles: None,
        author_is_bot: false,
        is_system: false,
        in_dobbys_thread: false,
        mentions_dobby: false,
        reply_to: None,
        sent_at: at(id.cast_signed()),
        edited_at: None,
        content: content.into(),
        attachments: vec![],
    }
}

fn edited(id: u64, content: &str, seconds: i64) -> PostedMessage {
    PostedMessage { edited_at: Some(at(seconds)), ..message(id, content) }
}

fn in_thread(message: PostedMessage, parent: Option<ChannelId>) -> PostedMessage {
    PostedMessage { at: MessageRef { channel: THREAD, ..message.at }, parent, ..message }
}

async fn remembering() -> (Store, tempfile::TempDir) {
    let (store, folder) = store();
    store.channels().remember([CHANNEL].into(), ADMIN, at(0)).await.unwrap();
    (store, folder)
}

/// The first column of each row, as text.
async fn all(store: &Store, sql: &'static str) -> Vec<String> {
    store
        .read("looking", move |db| db.prepare(sql)?.query_map([], |row| row.get(0))?.collect())
        .await
        .unwrap()
}

async fn words(store: &Store) -> Vec<String> {
    all(store, "SELECT content FROM readable_messages ORDER BY id").await
}

/// A topic of messages in one place, with a claim and a decision for each of `cited`.
async fn topic(store: &Store, channel: ChannelId, messages: &[(u64, &str)], cited: &[u64]) {
    // As it was sent, unless an edited one is stored.
    let hash = |id: u64| Fingerprint::of(&message(id, "")).0;
    let sources: Vec<_> = messages.iter().map(|(id, _)| (to_db(*id), hash(*id))).collect();
    let cited: Vec<_> = cited.iter().map(|id| (to_db(*id), hash(*id))).collect();
    let channel = to_db(channel.get());
    store
        .write("adding a topic", move |db| {
            db.execute(
                "INSERT INTO topics (channel_id, parent_id, title, summary, first_message_at,
                     last_message_at, created_at)
                 VALUES (?1, (SELECT max(parent_id) FROM messages WHERE channel_id = ?1), 'Secret',
                     'all of it', 0, 1, 2)",
                [channel],
            )?;
            let topic = db.last_insert_rowid();
            for (id, hash) in sources {
                db.execute(
                    "INSERT INTO topic_messages VALUES (?1, ?2, coalesce(
                         (SELECT content_hash FROM messages WHERE id = ?2), ?3))",
                    params![topic, id, hash],
                )?;
            }
            for (id, hash) in cited {
                let text = format!("claim {id}");
                db.execute(
                    "INSERT INTO claims (topic_id, text) VALUES (?1, ?2)",
                    params![topic, text],
                )?;
                let claim = db.last_insert_rowid();
                db.execute(
                    "INSERT INTO claim_sources VALUES (?1, ?2, coalesce(
                         (SELECT content_hash FROM messages WHERE id = ?2), ?3))",
                    params![claim, id, hash],
                )?;
                db.execute(
                    "INSERT INTO decisions (channel_id, parent_id, subject, value, status,
                         decided_at, topic_id)
                     SELECT channel_id, parent_id, ?2, 'yes', 'decided', 1, id FROM topics
                     WHERE id = ?1",
                    params![topic, format!("decision {id}")],
                )?;
                let decision = db.last_insert_rowid();
                db.execute(
                    "INSERT INTO decision_sources VALUES (?1, ?2, coalesce(
                         (SELECT content_hash FROM messages WHERE id = ?2), ?3))",
                    params![decision, id, hash],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

const TOPICS: &str = "SELECT title || ': ' || summary FROM readable_topics ORDER BY id";
const DECISIONS: &str = "SELECT subject FROM readable_decisions ORDER BY id";

#[tokio::test]
async fn only_chosen_channels_and_their_threads_are_remembered() {
    let (store, _folder) = remembering().await;
    let elsewhere = |message: PostedMessage| PostedMessage {
        at: MessageRef { channel: OTHER, ..message.at },
        ..message
    };
    let new = store
        .messages()
        .save(
            vec![
                message(1, "kept"),
                elsewhere(message(2, "other channel")),
                in_thread(message(3, "kept thread"), Some(CHANNEL)),
                in_thread(message(4, "second in thread"), Some(CHANNEL)),
                in_thread(message(5, "parent known from before"), None),
                PostedMessage { author_is_bot: true, ..message(6, "bot") },
                PostedMessage { is_system: true, ..message(7, "Sam pinned a message") },
            ],
            at(10),
        )
        .await
        .unwrap();
    let stored = ["kept", "kept thread", "second in thread", "parent known from before"];
    assert_eq!(words(&store).await, stored);
    let thread = ChannelPlace { id: THREAD, parent: Some(CHANNEL) };
    assert_eq!(new, [thread], "a new thread is told once");
    let places = store.messages().places().await.unwrap();
    assert_eq!(places, [ChannelPlace { id: CHANNEL, parent: None }, thread]);
}

#[tokio::test]
async fn a_late_edit_or_page_never_brings_a_deleted_message_back() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    messages.save(vec![message(1, "first")], at(10)).await.unwrap();
    // 2 was never stored: the page with it is still on its way when it is deleted.
    let gone = vec![MessageId::new(1), MessageId::new(2)];
    messages.delete(CHANNEL, gone.clone(), at(11)).await.unwrap();
    messages.edit(edited(1, "retried", 9), at(12)).await.unwrap();
    messages.edit(edited(1, "newer", 99), at(100)).await.unwrap();
    messages.save(vec![message(1, "page"), message(2, "page")], at(12)).await.unwrap();
    assert!(words(&store).await.is_empty());
    messages.delete(CHANNEL, gone, at(13)).await.unwrap();

    // The same for a whole thread, whose channel is still remembered.
    let late = || vec![in_thread(message(5, "late"), Some(CHANNEL))];
    messages.save(late(), at(12)).await.unwrap();
    deleted(&store, THREAD, 13).await;
    messages.save(late(), at(14)).await.unwrap();
    assert!(words(&store).await.is_empty());
    // And for a channel, until it is turned on again: then Discord listed it, so it is not gone.
    deleted(&store, CHANNEL, 15).await;
    messages.save(vec![message(7, "late")], at(17)).await.unwrap();
    assert!(words(&store).await.is_empty());
    store.channels().remember([CHANNEL].into(), ADMIN, at(16)).await.unwrap();
    messages.save(vec![message(7, "here"), message(1, "page")], at(17)).await.unwrap();
    assert_eq!(words(&store).await, ["here"], "a deleted message stays deleted");
}

/// Discord says that the channel or thread was deleted.
async fn deleted(store: &Store, channel: ChannelId, second: i64) {
    let change = vec![MessageChange::ChannelDeleted(channel)];
    let pending = store.changes().begin(change, at(second)).await.unwrap();
    store.messages().delete_channel(channel, at(second)).await.unwrap();
    store.changes().done(&pending).await.unwrap();
}

#[tokio::test]
async fn a_thread_that_was_only_not_found_can_come_back() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    let page = || vec![in_thread(message(5, "a"), Some(CHANNEL))];
    messages.save(page(), at(5)).await.unwrap();
    store.changes().not_found(THREAD, at(6)).await.unwrap();
    assert!(words(&store).await.is_empty(), "hidden at once");
    let pending = store.changes().retry(at(100)).await.unwrap().unwrap();
    assert_eq!(pending.change, MessageChange::ChannelDeleted(THREAD));
    messages.delete_channel(THREAD, at(100)).await.unwrap();
    store.changes().done(&[pending]).await.unwrap();
    assert!(all(&store, "SELECT content FROM messages").await.is_empty());
    messages.save(page(), at(101)).await.unwrap();
    assert_eq!(words(&store).await, ["a"]);
}

#[tokio::test]
async fn a_restored_meetings_decision_stays_hidden_when_its_channel_is_turned_off() {
    let (store, _folder) = remembering().await;
    let add = "INSERT INTO meetings (id, organizer_id, title, state, started_at)
                   VALUES (1, 1, 'Weekly', 'filed', 0);
               INSERT INTO decisions (id, channel_id, meeting_id, subject, value, status, decided_at)
                   VALUES (1, 2, 1, 'venue', 'hall', 'decided', 1);
               INSERT INTO decision_sources VALUES (1, 1, x'00');
               INSERT INTO unchecked_messages VALUES (1, 2);";
    store.write("adding", |db| db.execute_batch(add)).await.unwrap();
    assert!(all(&store, DECISIONS).await.is_empty());
    store.channels().forget([CHANNEL].into(), ADMIN, at(5)).await.unwrap();
    assert!(all(&store, DECISIONS).await.is_empty(), "nobody compared its message yet");
    store.messages().checked(CHANNEL, MessageId::new(0), MessageId::new(1)).await.unwrap();
    assert_eq!(all(&store, DECISIONS).await, ["venue"]);
}

#[tokio::test]
async fn an_older_version_never_replaces_a_newer_one() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    messages.edit(edited(1, "second", 20), at(20)).await.unwrap();
    topic(&store, CHANNEL, &[(1, "second")], &[1]).await;
    messages.edit(edited(1, "first", 10), at(21)).await.unwrap();
    messages.save(vec![message(1, "original")], at(21)).await.unwrap();
    assert_eq!(words(&store).await, ["second"]);
    assert_eq!(all(&store, TOPICS).await.len(), 1, "nothing changed, so nothing is rebuilt");
    messages.edit(edited(1, "third", 30), at(30)).await.unwrap();
    assert_eq!(words(&store).await, ["third"]);
    assert!(all(&store, TOPICS).await.is_empty());
    let found = "SELECT rowid || '' FROM messages_fts WHERE messages_fts MATCH 'second'";
    assert!(all(&store, found).await.is_empty());
}

#[tokio::test]
async fn a_late_version_changes_nothing_about_a_mention_of_dobby() {
    let (store, _folder) = remembering().await;
    let mention = |message| PostedMessage { mentions_dobby: true, ..message };
    // The page was read before the edit that added the mention, with the message known or not.
    for id in [10, 11] {
        if id == 10 {
            store.messages().save(vec![message(id, "old")], at(20)).await.unwrap();
        }
        let asked = mention(edited(id, "old, @Dobby?", 30));
        store.messages().edit(asked, at(30)).await.unwrap();
        store.messages().save(vec![message(id, "old")], at(31)).await.unwrap();
        assert!(words(&store).await.is_empty(), "{id}");
        // Without the mention it is an ordinary message again.
        store.messages().edit(edited(id, "new", 40), at(40)).await.unwrap();
        assert_eq!(words(&store).await, ["new"]);
        // A late one with the mention does not delete it.
        let late = mention(edited(id, "old, @Dobby?", 30));
        store.messages().save(vec![late], at(41)).await.unwrap();
        assert_eq!(words(&store).await, ["new"]);
        store.messages().delete(CHANNEL, vec![MessageId::new(id)], at(50)).await.unwrap();
    }
    let mentions = "SELECT 'one' FROM dobby_mentions";
    assert_eq!(all(&store, mentions).await.len(), 2);
    store.messages().save(vec![message(60, "last")], at(60)).await.unwrap();
    assert_eq!(MESSAGES_KEPT, SignedDuration::from_hours(90 * 24), "docs/privacy.md promises it");
    store.messages().expire(at(61) + MESSAGES_KEPT).await.unwrap();
    assert!(all(&store, mentions).await.is_empty());
}

#[tokio::test]
async fn a_change_sends_the_other_messages_of_a_topic_back_to_be_summarized() {
    let texts = [(1, "one"), (2, "two"), (3, "three")];
    for change in ["delete the cited", "delete the uncited", "edit", "preview"] {
        let (store, _folder) = remembering().await;
        let messages = store.messages();
        let stored = texts.iter().map(|(id, text)| message(*id, text)).collect();
        messages.save(stored, at(10)).await.unwrap();
        topic(&store, CHANNEL, &texts, &[1, 2]).await;
        let delete = |id| messages.delete(CHANNEL, vec![MessageId::new(id)], at(11));
        match change {
            "delete the cited" => delete(1).await.unwrap(),
            // The model read it, so it can have shaped every word.
            "delete the uncited" => delete(3).await.unwrap(),
            "edit" => messages.edit(edited(2, "zwei", 11), at(11)).await.unwrap(),
            // Discord sends an edit when it adds a preview to a link.
            _ => messages.edit(message(2, "two"), at(11)).await.unwrap(),
        }
        let left = all(&store, "SELECT message_id || '' FROM topic_messages").await.len();
        let topics = all(&store, TOPICS).await.len();
        let decisions = all(&store, DECISIONS).await.len();
        let expected = if change == "preview" { (3, 1, 2) } else { (0, 0, 0) };
        assert_eq!((left, topics, decisions), expected, "{change}");
    }
}

#[tokio::test]
async fn after_90_days_only_what_cites_a_deleted_message_goes() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    let texts = [(1, "one"), (2, "two"), (3, "three")];
    let stored = texts.iter().map(|(id, text)| message(*id, text)).collect();
    messages.save(stored, at(10)).await.unwrap();
    topic(&store, CHANNEL, &texts, &[1, 2]).await;
    let old = at(3) + MESSAGES_KEPT;
    assert_eq!(messages.expire(at(2) + MESSAGES_KEPT).await.unwrap().removed, 2);
    assert_eq!(words(&store).await, ["three"]);
    assert_eq!(messages.expire(old).await.unwrap().removed, 1);
    assert_eq!(all(&store, TOPICS).await, ["Secret: all of it"], "the summary stays");
    messages.save(vec![message(3, "three")], old).await.unwrap();
    assert!(words(&store).await.is_empty(), "an old page brings nothing back");

    messages.delete(CHANNEL, vec![MessageId::new(1)], old).await.unwrap();
    assert_eq!(all(&store, TOPICS).await, ["Earlier conversation: claim 2"]);
    assert_eq!(all(&store, DECISIONS).await, ["decision 2"]);
    let found = "SELECT rowid || '' FROM topics_fts WHERE topics_fts MATCH 'secret'";
    assert!(all(&store, found).await.is_empty());
    let old_edit = PostedMessage { edited_at: Some(old), ..message(2, "zwei") };
    messages.edit(old_edit, old).await.unwrap();
    assert!(all(&store, TOPICS).await.is_empty() && all(&store, DECISIONS).await.is_empty());
    assert!(words(&store).await.is_empty());
}

#[tokio::test]
async fn what_was_removed_is_in_no_file() {
    let secret = "zanzibar";
    for how in ["delete", "edit", "expire", "delete channel", "turn off"] {
        let (store, folder) = remembering().await;
        let messages = store.messages();
        let stored = vec![message(1, secret), in_thread(message(2, secret), Some(CHANNEL))];
        messages.save(stored, at(10)).await.unwrap();
        topic(&store, CHANNEL, &[(1, secret)], &[1]).await;
        topic(&store, THREAD, &[(2, secret)], &[2]).await;
        let rename = "UPDATE claims SET text = 'zanzibar'";
        store.write("quoting", |db| db.execute(rename, [])).await.unwrap();
        let found = || {
            std::fs::read_dir(folder.path()).unwrap().any(|entry| {
                let bytes = std::fs::read(entry.unwrap().path()).unwrap();
                bytes.windows(secret.len()).any(|part| part == secret.as_bytes())
            })
        };
        assert!(found());
        let both = [1, 2].map(MessageId::new).to_vec();
        match how {
            "delete" => messages.delete(CHANNEL, both, at(11)).await.unwrap(),
            "edit" => {
                messages.edit(edited(1, "x", 11), at(11)).await.unwrap();
                messages.edit(in_thread(edited(2, "x", 11), Some(CHANNEL)), at(11)).await.unwrap();
            }
            "expire" => {
                // Summaries stay, so take their quotes out by hand: they never have any.
                store.write("", |db| db.execute("DELETE FROM topics", [])).await.unwrap();
                assert_eq!(messages.expire(at(9) + MESSAGES_KEPT).await.unwrap().removed, 2);
            }
            "delete channel" => messages.delete_channel(CHANNEL, at(11)).await.unwrap(),
            _ => store.channels().forget([CHANNEL].into(), ADMIN, at(11)).await.unwrap(),
        }
        store.sweep().await.unwrap();
        assert!(!found(), "{how}");
        assert!(all(&store, TOPICS).await.is_empty(), "{how}");
        assert!(all(&store, DECISIONS).await.is_empty(), "{how}");
    }
}

#[tokio::test]
async fn turning_a_channel_off_keeps_a_meetings_decision_and_deleting_it_does_not() {
    let (store, _folder) = remembering().await;
    let add = "INSERT INTO meetings (id, organizer_id, title, state, started_at)
                   VALUES (1, 1, 'Weekly', 'filed', 0);
               INSERT INTO decisions (channel_id, meeting_id, subject, value, status, decided_at)
                   VALUES (2, 1, 'venue', 'hall', 'decided', 1);";
    store.write("adding a meeting", |db| db.execute_batch(add)).await.unwrap();
    store.channels().forget([CHANNEL].into(), ADMIN, at(5)).await.unwrap();
    store.channels().forget([CHANNEL].into(), ADMIN, at(5)).await.unwrap();
    assert_eq!(all(&store, DECISIONS).await, ["venue"]);
    let place = ChannelPlace { id: CHANNEL, parent: None };
    assert_eq!(store.messages().places().await.unwrap(), [place], "it is still checked");
    store.messages().save(vec![message(1, "late")], at(6)).await.unwrap();
    assert!(words(&store).await.is_empty());
    let log = store.audit().latest(10).await.unwrap();
    let log: Vec<_> = log.iter().map(|entry| entry.action.as_str()).collect();
    assert_eq!(log, ["memory.off", "memory.on"], "each change once");
    store.messages().delete_channel(CHANNEL, at(7)).await.unwrap();
    assert!(all(&store, DECISIONS).await.is_empty());
}

#[tokio::test]
async fn a_meetings_decision_follows_an_edit_in_a_channel_that_is_not_remembered() {
    let (store, _folder) = store();
    let hash = Fingerprint::of(&message(1, "hall")).0;
    let add = store.write("adding a decision", move |db| {
        db.execute_batch(
            "INSERT INTO meetings (id, organizer_id, title, state, started_at)
                 VALUES (1, 1, 'Weekly', 'filed', 0);
             INSERT INTO decisions (id, channel_id, meeting_id, subject, value, status, decided_at)
                 VALUES (1, 2, 1, 'venue', 'hall', 'decided', 1);",
        )?;
        db.execute("INSERT INTO decision_sources VALUES (1, 1, ?1)", [hash])
    });
    add.await.unwrap();
    store.messages().edit(message(1, "hall"), at(5)).await.unwrap();
    assert_eq!(all(&store, DECISIONS).await, ["venue"]);
    store.messages().edit(edited(1, "library", 6), at(6)).await.unwrap();
    assert!(all(&store, DECISIONS).await.is_empty() && words(&store).await.is_empty());
}

#[tokio::test]
async fn a_thread_without_its_parent_is_refused() {
    let (store, _folder) = remembering().await;
    let stored = vec![in_thread(message(1, "a"), Some(CHANNEL))];
    store.messages().save(stored, at(5)).await.unwrap();
    for sql in [
        "INSERT INTO topics (channel_id, title, summary, first_message_at, last_message_at,
             created_at) VALUES (21, 'a', 'a', 0, 1, 2)",
        "INSERT INTO decisions (channel_id, subject, value, status, decided_at)
             VALUES (21, 'a', 'a', 'decided', 1)",
    ] {
        assert!(store.write("adding", |db| db.execute(sql, [])).await.is_err());
        let with_parent = sql.replace("(channel_id,", "(parent_id, channel_id,");
        let with_parent = with_parent.replace("VALUES (21,", "VALUES (2, 21,");
        store.write("adding", move |db| db.execute(&with_parent, [])).await.unwrap();
    }
}

#[tokio::test]
async fn a_restored_summary_is_hidden_until_its_sources_were_compared() {
    const ANY: Setting<bool> = Setting::new("any");
    let (store, folder) = remembering().await;
    let texts = [(1, "one"), (2, "two")];
    let stored = texts.iter().map(|(id, text)| message(*id, text)).collect();
    store.messages().save(stored, at(10)).await.unwrap();
    topic(&store, CHANNEL, &texts, &[1]).await;
    store.settings().set(&ANY, &true, None, at(1)).await.unwrap();
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    assert!(store.messages().unchecked_places().await.unwrap().is_empty());

    let restored = Store::open(&copy).unwrap();
    restored.finish_restore(at(20)).await.unwrap();
    let messages = restored.messages();
    let nothing = async || {
        all(&restored, TOPICS).await.is_empty() && all(&restored, DECISIONS).await.is_empty()
    };
    assert!(nothing().await && !messages.unchecked_places().await.unwrap().is_empty());
    let known = messages.known(CHANNEL, MessageId::new(0), 10).await.unwrap();
    let known: Vec<_> = known.iter().map(|known| (known.id.get(), known.has_words)).collect();
    assert_eq!(known, [(1, false), (2, false)]);
    messages.checked(CHANNEL, MessageId::new(0), MessageId::new(1)).await.unwrap();
    assert!(nothing().await, "the uncited message counts as well");

    // The second was deleted after the backup was made.
    let at_second = MessageRef { channel: CHANNEL, message: MessageId::new(2) };
    let change = vec![MessageChange::Deleted(at_second)];
    restored.changes().begin(change, at(21)).await.unwrap();
    messages.checked(CHANNEL, MessageId::new(1), MessageId::new(2)).await.unwrap();
    assert!(messages.unchecked_places().await.unwrap().is_empty() && nothing().await);
}

#[tokio::test]
async fn known_messages_come_in_order_and_in_parts() {
    let (store, _folder) = remembering().await;
    let stored = (1..=5).map(|id| message(id, "a")).collect();
    store.messages().save(stored, at(10)).await.unwrap();
    topic(&store, CHANNEL, &[(1, "a"), (2, "a")], &[1]).await;
    let known = store.messages().known(CHANNEL, MessageId::new(1), 3).await.unwrap();
    let ids: Vec<_> = known.iter().map(|known| known.id.get()).collect();
    assert_eq!(ids, [2, 3, 4]);
    assert!(known.iter().all(|known| known.has_words));
}

#[tokio::test]
async fn forgetting_a_channel_reaches_what_points_to_it_from_elsewhere() {
    let (store, _folder) = remembering().await;
    let stored = vec![message(1, "a"), in_thread(message(2, "b"), Some(CHANNEL))];
    store.messages().save(stored, at(5)).await.unwrap();
    let add = "INSERT INTO tasks (id, title, created_by, owner_id, state, channel_id, created_at,
                   updated_at) VALUES (1, 'chairs', 1, 1, 'accepted', NULL, 0, 0),
                   (2, 'tables', 1, 1, 'accepted', NULL, 0, 0);
               INSERT INTO task_sources VALUES (1, 1, x'00'), (1, 8, x'00'), (2, 9, x'00');
               INSERT INTO decisions (id, channel_id, subject, value, status, decided_at)
                   VALUES (8, 2, 'date', 'May 9', 'decided', 2), (9, 3, 'venue', 'hall', 'decided', 1);
               INSERT INTO decisions (id, channel_id, subject, value, status, decided_at,
                   superseded_by) VALUES (7, 3, 'date', 'May 2', 'decided', 1, 8);";
    store.write("adding", |db| db.execute_batch(add)).await.unwrap();
    store.channels().forget([CHANNEL].into(), ADMIN, at(6)).await.unwrap();
    assert_eq!(all(&store, DECISIONS).await, ["venue"], "the replaced one is not current again");
    assert_eq!(all(&store, "SELECT message_id || '' FROM task_sources").await, ["9"]);
    assert_eq!(all(&store, "SELECT title FROM tasks").await, ["chairs", "tables"]);
}

#[tokio::test]
async fn sources_of_tasks_are_compared_and_give_no_place_to_answers() {
    let (store, _folder) = remembering().await;
    let elsewhere = ChannelId::new(80);
    let add = "INSERT INTO tasks (id, title, created_by, owner_id, state, channel_id, created_at,
                   updated_at) VALUES (1, 'chairs', 1, 1, 'accepted', 80, 0, 0),
                   (2, 'typed in', 1, 1, 'accepted', 81, 0, 0);
               INSERT INTO task_sources VALUES (1, 5, x'00');";
    store.write("adding", |db| db.execute_batch(add)).await.unwrap();
    assert_eq!(store.messages().places_of_tasks().await.unwrap(), [elsewhere]);
    assert!(!store.messages().places().await.unwrap().iter().any(|place| place.id == elsewhere));
    let known = store.messages().known(elsewhere, MessageId::new(0), 9).await.unwrap();
    let source = KnownMessage { id: MessageId::new(5), fingerprint: None, has_words: false };
    assert_eq!(known, [source]);
}

#[tokio::test]
async fn an_edit_in_a_thread_counts_without_its_parent() {
    let (store, _folder) = remembering().await;
    let first = in_thread(message(1, "door code 4821"), Some(CHANNEL));
    store.messages().save(vec![first], at(5)).await.unwrap();
    let now = in_thread(edited(1, "removed", 6), None);
    store.messages().edit(now, at(6)).await.unwrap();
    assert_eq!(words(&store).await, ["removed"]);
    // And it still goes with its channel.
    store.channels().forget([CHANNEL].into(), ADMIN, at(7)).await.unwrap();
    assert!(all(&store, "SELECT content FROM messages").await.is_empty());
}

#[tokio::test]
async fn words_stay_when_discord_sends_none_without_an_edit() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    messages.save(vec![message(1, "a"), message(2, "")], at(5)).await.unwrap();
    messages.edit(message(1, ""), at(6)).await.unwrap();
    messages.save(vec![message(2, "b")], at(6)).await.unwrap();
    assert_eq!(words(&store).await, ["a", "b"]);
    messages.edit(edited(1, "", 7), at(7)).await.unwrap();
    assert_eq!(words(&store).await, ["", "b"], "only a file is left in it");
}

#[tokio::test]
async fn an_old_source_that_nothing_rests_on_is_not_asked_for() {
    let (store, _folder) = remembering().await;
    topic(&store, CHANNEL, &[(1, "a")], &[1]).await;
    let add = "INSERT INTO unchecked_messages VALUES (1, 2), (2, 21)";
    store.write("adding", |db| db.execute(add, [])).await.unwrap();
    let place = ChannelPlace { id: CHANNEL, parent: None };
    assert_eq!(store.messages().unchecked_places().await.unwrap(), [place]);
    assert_eq!(all(&store, "SELECT message_id || '' FROM unchecked_messages").await, ["1"]);
}

#[tokio::test]
async fn only_recent_places_are_listed_and_empty_topics_end_with_their_messages() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    messages.save(vec![in_thread(message(1, "a"), Some(CHANNEL))], at(5)).await.unwrap();
    topic(&store, THREAD, &[(1, "a")], &[1]).await;
    let hide = "INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                    last_message_at, created_at, hidden_at) VALUES (9, 2, '', '', 1, 1, 1, 1);
                INSERT INTO topic_messages VALUES (9, 8, x'00');";
    store.write("adding", |db| db.execute_batch(hide)).await.unwrap();
    let thread = ChannelPlace { id: THREAD, parent: Some(CHANNEL) };
    let recent = async |since| messages.places_since(at(since)).await.unwrap().contains(&thread);
    assert!(recent(1).await && !recent(2).await);
    let empty = "SELECT id || '' FROM topics WHERE hidden_at IS NOT NULL";
    messages.expire(at(0) + MESSAGES_KEPT).await.unwrap();
    assert_eq!(all(&store, empty).await, ["9"]);
    messages.expire(at(1) + MESSAGES_KEPT).await.unwrap();
    assert!(all(&store, empty).await.is_empty());
    assert_eq!(all(&store, TOPICS).await.len(), 1);
}

#[tokio::test]
async fn shortly_before_90_days_only_what_cites_a_changed_message_goes() {
    let week = SignedDuration::from_hours(7 * 24);
    let late = at(1) + MESSAGES_KEPT - week;
    for (now, stays) in [(late - SignedDuration::from_secs(1), false), (late, true)] {
        for change in ["delete", "edit"] {
            let (store, _folder) = remembering().await;
            let messages = store.messages();
            let texts = [(1, "one"), (2, "two"), (3, "three"), (4, "four")];
            let stored = texts.iter().map(|(id, text)| message(*id, text)).collect();
            messages.save(stored, at(10)).await.unwrap();
            topic(&store, CHANNEL, &texts, &[1, 2]).await;
            match change {
                "delete" => messages.delete(CHANNEL, vec![MessageId::new(2)], now).await.unwrap(),
                _ => messages.edit(edited(2, "zwei", 11), now).await.unwrap(),
            }
            let left = (all(&store, TOPICS).await, all(&store, DECISIONS).await);
            if !stays {
                assert_eq!(left, (vec![], vec![]), "all is built again");
                continue;
            }
            assert_eq!(left.0, ["Earlier conversation: claim 1"]);
            assert_eq!(left.1, ["decision 1"]);
            let waiting = messages.unsummarized(CHANNEL, now, 9).await.unwrap();
            let waiting: Vec<_> = waiting.iter().map(|message| message.at.message.get()).collect();
            let expected: &[u64] = if change == "edit" { &[2] } else { &[] };
            assert_eq!(waiting, expected, "what stays is not found twice");

            // Without its last claim, a decision still stays, and is not found twice either.
            store
                .write("removing a claim", |db| db.execute("DELETE FROM claims", []))
                .await
                .unwrap();
            for id in [3, 4] {
                messages.delete(CHANNEL, vec![MessageId::new(id)], now).await.unwrap();
            }
            assert!(all(&store, TOPICS).await.is_empty());
            assert_eq!(all(&store, DECISIONS).await, ["decision 1"]);
            assert_eq!(messages.unsummarized(CHANNEL, now, 9).await.unwrap().len(), expected.len());
            let expired = messages.expire(at(9) + MESSAGES_KEPT).await.unwrap();
            assert_eq!(
                expired.unread as usize,
                expected.len(),
                "only the edited one was in no summary"
            );
            assert_eq!(all(&store, DECISIONS).await, ["decision 1"], "after 90 days too");
        }
    }
}

#[tokio::test]
async fn a_decision_that_stayed_is_not_found_twice_once_the_oldest_message_goes() {
    let (store, _folder) = remembering().await;
    let messages = store.messages();
    let texts = [(1, "one"), (2, "two"), (3, "three")];
    let stored = texts.iter().map(|(id, text)| message(*id, text)).collect();
    messages.save(stored, at(10)).await.unwrap();
    topic(&store, CHANNEL, &texts, &[2, 3]).await;
    store.write("removing a claim", |db| db.execute("DELETE FROM claims", [])).await.unwrap();
    // Only the first message is so old that its topic is not built again.
    let now = at(1) + MESSAGES_KEPT - SignedDuration::from_hours(7 * 24);
    for id in [2, 1] {
        messages.delete(CHANNEL, vec![MessageId::new(id)], now).await.unwrap();
        assert_eq!(all(&store, DECISIONS).await, ["decision 3"]);
        assert!(!words(&store).await.is_empty());
        assert!(messages.unsummarized(CHANNEL, now, 9).await.unwrap().is_empty());
    }
}
