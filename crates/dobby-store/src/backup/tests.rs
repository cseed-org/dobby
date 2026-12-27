use super::{COPIED, LEFT_OUT, RESTORED_AT};
use crate::{
    JobNames, LeaseOwner, NewJob, Setting, Store,
    testing::{at, store},
};
use dobby_core::{
    ErrorKind,
    access::AccessLevel,
    action::{ActionState, ApprovalRule, NewAction, Parameters},
    ids::UserId,
};
use jiff::SignedDuration;
use serde_json::{Value, json};

#[tokio::test]
async fn every_table_is_copied_or_left_out_on_purpose() {
    let (store, _folder) = store();
    let tables: Vec<String> = store
        .read("listing tables", |db| {
            db.prepare(
                "SELECT name FROM sqlite_schema WHERE type = 'table'
                     AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
                     AND name NOT LIKE '%\\_fts%' ESCAPE '\\' ORDER BY name",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
        })
        .await
        .unwrap();
    let mut listed = [COPIED, LEFT_OUT].concat();
    listed.sort_unstable();
    assert_eq!(tables, listed, "add the table to COPIED or LEFT_OUT in backup.rs");
}

#[tokio::test]
async fn a_restore_repeats_no_approval_and_no_single_job() {
    let (store, folder) = store();
    let action = || NewAction {
        requester: UserId::new(1),
        tool: "post".into(),
        target: "instagram".into(),
        parameters: Parameters::new(&json!({})),
        approval: ApprovalRule::Requester,
        files: 0,
        expires_at: at(1000),
    };
    let level = AccessLevel::Officer;
    let waiting = store.actions().propose(action(), at(1)).await.unwrap();
    let running = store.actions().propose(action(), at(1)).await.unwrap();
    let nonce = running.nonce.clone();
    store.actions().approve(running.id, nonce, UserId::new(1), level, at(2)).await.unwrap();
    for (key, due, max_attempts) in [("once", 10, 1), ("often", 10, 3), ("later", 90, 1)] {
        let job = NewJob {
            name: "example",
            key: key.into(),
            occurrence: at(due),
            run_at: at(due),
            payload: Value::from(key),
            max_attempts,
        };
        store.jobs().add(job).await.unwrap();
    }
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();

    let restored = Store::open(&copy).unwrap();
    for (card, state) in [(&waiting, ActionState::Expired), (&running, ActionState::Unknown)] {
        assert_eq!(restored.actions().get(card.id).await.unwrap().unwrap().state, state);
        let nonce = card.nonce.clone();
        let press = restored.actions().approve(card.id, nonce, UserId::new(1), level, at(3));
        assert_eq!(press.await.unwrap_err().kind(), ErrorKind::NotFound);
    }
    assert_eq!(restored.finish_restore(at(50)).await.unwrap(), 1);
    assert_eq!(restored.settings().get(&RESTORED_AT).await.unwrap(), Some(at(50)));
    assert_eq!(store.settings().get(&RESTORED_AT).await.unwrap(), None);
    assert_eq!(restored.finish_restore(at(95)).await.unwrap(), 0, "only the first time");
    assert_eq!(store.finish_restore(at(50)).await.unwrap(), 0, "not in the live database");
    let owner = LeaseOwner::new().unwrap();
    let mut ran = Vec::new();
    let lease = SignedDuration::from_mins(1);
    while let Some(job) =
        restored.jobs().claim(&owner, at(100), lease, JobNames::AllBut(vec![])).await.unwrap()
    {
        ran.push(job.payload);
    }
    assert_eq!(ran, ["often", "later"]);
}

#[tokio::test]
async fn a_failed_backup_leaves_nothing_behind() {
    let (store, folder) = store();
    store
        .write("breaking the test database", |db| {
            db.execute_batch(
                "PRAGMA defer_foreign_keys = ON; DROP TABLE claim_sources;
                 CREATE TABLE claim_sources (wrong TEXT) STRICT;
                 INSERT INTO claim_sources VALUES ('x');",
            )
        })
        .await
        .unwrap();
    assert!(store.backup(&folder.path().join("copy.sqlite3")).await.is_err());
    let left = std::fs::read_dir(folder.path()).unwrap();
    let left = left
        .filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().starts_with("copy"));
    assert_eq!(left.count(), 0);
}

#[tokio::test]
async fn a_backup_restores_everything_but_messages() {
    const NAME: Setting<String> = Setting::new("name");
    let (store, folder) = store();
    store.settings().set(&NAME, &"Dobby".to_owned(), None, at(1)).await.unwrap();
    store
        .write("filling the test database", |db| {
            db.execute_batch(
                "INSERT INTO messages (id, channel_id, author_id, author_name, content,
                     content_hash, sent_at, expires_at)
                 VALUES (1, 2, 3, 'Synthetic', 'zanzibar', x'00', 0, 1);
                 INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                     last_message_at, created_at) VALUES (1, 2, 'Mixer', 'Moved.', 0, 1, 2);
                 INSERT INTO claims VALUES (1, 1, 'The mixer moved.');
                 INSERT INTO claim_sources VALUES (1, 1, x'00');
                 INSERT INTO deleted_messages VALUES (9, 2, 5);",
            )
        })
        .await
        .unwrap();

    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    assert!(store.backup(&copy).await.is_err(), "it never replaces a file");
    let names: Vec<_> = std::fs::read_dir(folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("copy"))
        .collect();
    assert_eq!(names, ["copy.sqlite3"]);
    let bytes = std::fs::read(&copy).unwrap();
    for word in ["zanzibar", "Synthetic"] {
        assert!(!bytes.windows(word.len()).any(|part| part == word.as_bytes()), "{word}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let restored = Store::open(&copy).unwrap();
    assert_eq!(restored.settings().get(&NAME).await.unwrap().unwrap(), "Dobby");
    let counts: [i64; 5] = restored
        .read("counting", |db| {
            let count = |sql: &str| db.query_row(sql, [], |row| row.get(0));
            Ok([
                count("SELECT count(*) FROM messages")?,
                count("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'zanzibar'")?,
                count("SELECT count(*) FROM claim_sources")?,
                count("SELECT count(*) FROM deleted_messages")?,
                count("SELECT count(*) FROM topics_fts WHERE topics_fts MATCH 'mixer'")?,
            ])
        })
        .await
        .unwrap();
    assert_eq!(counts, [0, 0, 1, 1, 1]);
}
