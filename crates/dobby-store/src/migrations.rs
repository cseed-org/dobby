//! The schema's history: numbered files, applied in order, embedded in the binary. There is no way
//! back; restore a backup instead.

use crate::{DISK_FULL, DbContext, is_full};
use dobby_core::{Error, Result};
use rusqlite::Connection;
use rusqlite_migration::{M, Migrations};

/// One line per file in `migrations/`, in order. Never change a file that is on `main`.
const FILES: &[(&str, &str)] = &[
    ("0001_base.sql", include_str!("../migrations/0001_base.sql")),
    ("0002_connector_health.sql", include_str!("../migrations/0002_connector_health.sql")),
    ("0003_tasks.sql", include_str!("../migrations/0003_tasks.sql")),
    ("0004_instagram_dms.sql", include_str!("../migrations/0004_instagram_dms.sql")),
    ("0005_action_cards.sql", include_str!("../migrations/0005_action_cards.sql")),
    ("0006_memory.sql", include_str!("../migrations/0006_memory.sql")),
    ("0007_action_files.sql", include_str!("../migrations/0007_action_files.sql")),
    ("0008_dashboard.sql", include_str!("../migrations/0008_dashboard.sql")),
    ("0009_replaced_decisions.sql", include_str!("../migrations/0009_replaced_decisions.sql")),
    ("0010_sign_in.sql", include_str!("../migrations/0010_sign_in.sql")),
    ("0011_what_actions_were.sql", include_str!("../migrations/0011_what_actions_were.sql")),
    ("0012_summary_limits.sql", include_str!("../migrations/0012_summary_limits.sql")),
    ("0013_waiting_dms.sql", include_str!("../migrations/0013_waiting_dms.sql")),
    ("0014_meetings.sql", include_str!("../migrations/0014_meetings.sql")),
    ("0015_meeting_requests.sql", include_str!("../migrations/0015_meeting_requests.sql")),
    ("0016_meeting_drafts.sql", include_str!("../migrations/0016_meeting_drafts.sql")),
    ("0017_recordings.sql", include_str!("../migrations/0017_recordings.sql")),
    ("0018_recording_notes.sql", include_str!("../migrations/0018_recording_notes.sql")),
    ("0019_no_offer_dms.sql", include_str!("../migrations/0019_no_offer_dms.sql")),
];

fn all() -> Migrations<'static> {
    Migrations::new(FILES.iter().map(|(_, sql)| M::up(sql).foreign_key_check()).collect())
}

/// The schema that this program makes, as SQLite's `user_version`.
pub(crate) fn newest() -> i64 {
    i64::try_from(FILES.len()).unwrap_or(i64::MAX)
}

pub(crate) fn apply(db: &mut Connection) -> Result<()> {
    apply_all(db, &all())
}

fn apply_all(db: &mut Connection, migrations: &Migrations<'_>) -> Result<()> {
    let foreign_keys = |db: &Connection, on: bool| {
        db.pragma_update(None, "foreign_keys", on).context("updating the database")
    };
    // While they are on, replacing a table deletes the rows that refer to it. Each migration ends
    // with a check of all references instead.
    foreign_keys(db, false)?;
    migrations.to_latest(db).map_err(|error| {
        let context = match error {
            rusqlite_migration::Error::MigrationDefinition(_) => {
                "updating the database: it is from a newer version of Dobby"
            }
            _ => "updating the database",
        };
        let known = Error::internal(context);
        let is_full = matches!(&error,
            rusqlite_migration::Error::RusqliteError { err, .. } if is_full(err));
        let is_newer = matches!(error, rusqlite_migration::Error::MigrationDefinition(_));
        let known = match (is_full, is_newer) {
            (true, _) => known.told(DISK_FULL),
            (_, true) => known.told(
                "This data is from a newer Dobby. Use that version again, or a backup from before the \
                 update: docs/install.md#go-back-a-version",
            ),
            _ => known,
        };
        known.caused_by(error)
    })?;
    foreign_keys(db, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn migrations_apply_and_are_forward_only() {
        all().validate().unwrap();
        let mut db = Connection::open_in_memory().unwrap();
        apply(&mut db).unwrap();
        apply(&mut db).unwrap();
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(usize::try_from(version).unwrap(), FILES.len());
        db.pragma_update(None, "user_version", version + 1).unwrap();
        assert!(apply(&mut db).unwrap_err().to_string().contains("newer version"));
    }

    #[test]
    fn every_file_is_listed_and_numbered_without_gaps() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut on_disk: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        on_disk.sort();
        assert_eq!(on_disk, FILES.iter().map(|(name, _)| *name).collect::<Vec<_>>());
        for (index, name) in on_disk.iter().enumerate() {
            assert!(name.starts_with(&format!("{:04}_", index + 1)), "{name}");
        }
    }

    #[test]
    fn replacing_a_table_keeps_what_refers_to_it() {
        let first = "CREATE TABLE a (id INTEGER PRIMARY KEY);
             CREATE TABLE b (a_id INTEGER REFERENCES a (id) ON DELETE CASCADE);
             INSERT INTO a VALUES (1);
             INSERT INTO b VALUES (1);";
        let second = "CREATE TABLE new_a (id INTEGER PRIMARY KEY, more TEXT);
             INSERT INTO new_a (id) SELECT id FROM a;
             DROP TABLE a;
             ALTER TABLE new_a RENAME TO a;";
        let mut db = Connection::open_in_memory().unwrap();
        for steps in [&[first][..], &[first, second]] {
            let steps = steps.iter().map(|sql| M::up(sql).foreign_key_check()).collect();
            apply_all(&mut db, &Migrations::new(steps)).unwrap();
        }
        let left: i64 = db.query_row("SELECT count(*) FROM b", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 1);
        assert!(db.execute("INSERT INTO b VALUES (2)", []).is_err(), "references count again");
    }

    #[test]
    fn recordings_keep_their_text_and_never_get_an_old_number_again() {
        let mut db = Connection::open_in_memory().unwrap();
        let before = FILES[..17].iter().map(|(_, sql)| M::up(sql)).collect();
        apply_all(&mut db, &Migrations::new(before)).unwrap();
        let add = |db: &Connection, token: &str| {
            let new = "INSERT INTO recordings (meeting, officer_id, token_hash, form_key, state, started_at, seen_at)
                 VALUES ('m', 1, CAST(?1 AS BLOB), 'key', 'heard', 0, 0)";
            db.execute(new, [token]).unwrap();
            db.last_insert_rowid()
        };
        let kept = add(&db, "a");
        let text = "INSERT INTO recording_text (recording_id, start_ms, end_ms, text) VALUES (?1, 0, 1, 'hello')";
        db.execute(text, [kept]).unwrap();
        let forgotten = add(&db, "b");
        db.execute("DELETE FROM recordings WHERE id = ?1", [forgotten]).unwrap();

        apply(&mut db).unwrap();
        let count = |table: &str| -> i64 {
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
        };
        assert_eq!((count("recordings"), count("recording_text")), (1, 1));
        assert!(add(&db, "c") > forgotten);
        db.execute("DELETE FROM recordings WHERE id = ?1", [kept]).unwrap();
        assert_eq!(count("recording_text"), 0, "its text goes with it");
    }

    #[test]
    fn a_dm_about_an_offer_that_an_earlier_version_planned_is_gone_and_the_offer_stays() {
        let mut db = Connection::open_in_memory().unwrap();
        let before = FILES[..18].iter().map(|(_, sql)| M::up(sql)).collect();
        apply_all(&mut db, &Migrations::new(before)).unwrap();
        db.execute_batch(
            "INSERT INTO tasks (id, title, created_by, owner_id, state, created_at, updated_at)
             VALUES (1, 'Book the room', 1, 2, 'offered', 0, 0);
             INSERT INTO task_offers (task_id, from_id, to_id, created_at) VALUES (1, 1, 2, 0);
             INSERT INTO task_people (person_id, muted_at, asked_at) VALUES (2, 3, 4);
             INSERT INTO jobs (name, schedule_key, occurrence, payload, run_at, max_attempts)
             VALUES ('task_offers', 'task_offers:2', 9, '{\"person\": \"2\"}', 9, 3),
                 ('reminders', 'reminders', 9, 'null', 9, 3);",
        )
        .unwrap();
        apply(&mut db).unwrap();
        let read = |sql: &str| -> String { db.query_row(sql, [], |row| row.get(0)).unwrap() };
        assert_eq!(read("SELECT group_concat(name) FROM jobs"), "reminders");
        assert_eq!(read("SELECT state FROM task_offers"), "waiting");
        let person = "SELECT muted_at || ' ' || (asked_at IS NULL) FROM task_people";
        assert_eq!(read(person), "3 1", "the choice about reminders stays");
    }

    fn database() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA trusted_schema = OFF;").unwrap();
        apply(&mut db).unwrap();
        db
    }

    #[test]
    fn search_follows_edits_and_deletions() {
        let db = database();
        let found = |word: &str| -> i64 {
            db.query_row(
                "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1",
                [word],
                |row| row.get(0),
            )
            .unwrap()
        };
        db.execute_batch(
            "INSERT INTO messages (id, channel_id, author_id, author_name, content, content_hash,
                 sent_at, expires_at)
             VALUES (1, 2, 3, 'Sam', 'the mixer moved', x'00', 0, 1);",
        )
        .unwrap();
        assert_eq!((found("mixer"), found("sam")), (1, 1));
        db.execute("UPDATE messages SET content = 'the picnic moved' WHERE id = 1", []).unwrap();
        assert_eq!((found("mixer"), found("picnic")), (0, 1));
        db.execute("DELETE FROM messages WHERE id = 1", []).unwrap();
        assert_eq!(found("picnic"), 0);
        for index in ["messages_fts", "topics_fts", "decisions_fts"] {
            let on: i64 = db
                .query_row(
                    &format!("SELECT v FROM {index}_config WHERE k = 'secure-delete'"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(on, 1, "{index}");
        }
    }

    #[test]
    fn a_database_from_before_the_summary_limits_keeps_its_messages_and_their_search() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA trusted_schema = OFF;").unwrap();
        let before = FILES.iter().take_while(|(name, _)| *name != "0012_summary_limits.sql");
        let before: Vec<_> = before.map(|(_, sql)| M::up(sql).foreign_key_check()).collect();
        assert_eq!(before.len(), 11);
        apply_all(&mut db, &Migrations::new(before)).unwrap();
        db.execute_batch(
            "INSERT INTO messages (id, channel_id, author_id, author_name, content, content_hash,
                 sent_at, expires_at)
             VALUES (1, 2, 3, 'Sam', 'the mixer moved', x'00', 0, 1);",
        )
        .unwrap();
        apply(&mut db).unwrap();
        let found = |word: &str| -> Vec<Option<i64>> {
            db.prepare(
                "SELECT m.rebuilt_at FROM messages_fts JOIN readable_messages AS m
                     ON m.id = messages_fts.rowid WHERE messages_fts MATCH ?1",
            )
            .unwrap()
            .query_map([word], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        assert_eq!(found("mixer"), [None], "it was never summarized again");
        let changes = db.total_changes();
        db.execute("UPDATE messages SET rebuilt_at = 5", []).unwrap();
        assert_eq!(db.total_changes() - changes, 1, "the search index has no part in it");
        assert_eq!(found("mixer"), [Some(5)]);
        db.execute("UPDATE messages SET content = 'the picnic moved'", []).unwrap();
        assert_eq!((found("mixer").len(), found("picnic").len()), (0, 1));
    }

    #[test]
    fn topics_and_the_audit_log_cannot_be_rewritten() {
        let db = database();
        db.execute_batch(
            "INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                 last_message_at, created_at) VALUES (1, 2, 'Mixer', 'Moved.', 0, 1, 2);
             INSERT INTO claims (id, topic_id, text) VALUES (1, 1, 'The mixer moved.');
             INSERT INTO claim_sources VALUES (1, 9, x'00');
             INSERT INTO audit_log (at, action, subject, outcome) VALUES (0, 'a', 'b', 'c');",
        )
        .unwrap();
        assert!(db.execute("UPDATE topics SET summary = 'Other.'", []).is_err());
        assert!(db.execute("UPDATE audit_log SET outcome = 'd'", []).is_err());
        db.execute("UPDATE topics SET hidden_at = 3", []).unwrap();
        db.execute("DELETE FROM topics", []).unwrap();
        let left: i64 =
            db.query_row("SELECT count(*) FROM claim_sources", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0);
    }
}
