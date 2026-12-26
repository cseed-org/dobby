//! The schema's history: numbered files, applied in order, embedded in the binary. There is no way
//! back; restore a backup instead.

use dobby_core::{Error, Result};
use rusqlite::Connection;
use rusqlite_migration::{M, Migrations};

/// One line per file in `migrations/`, in order. Never change a file that is on `main`.
const FILES: &[(&str, &str)] = &[("0001_base.sql", include_str!("../migrations/0001_base.sql"))];

fn all() -> Migrations<'static> {
    Migrations::new(FILES.iter().map(|(_, sql)| M::up(sql).foreign_key_check()).collect())
}

pub(crate) fn apply(db: &mut Connection) -> Result<()> {
    all().to_latest(db).map_err(|error| {
        let context = match error {
            rusqlite_migration::Error::MigrationDefinition(_) => {
                "updating the database: it is from a newer version of Dobby"
            }
            _ => "updating the database",
        };
        Error::internal(context).caused_by(error)
    })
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

    fn database() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;").unwrap();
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
        for index in ["messages_fts", "topics_fts"] {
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
